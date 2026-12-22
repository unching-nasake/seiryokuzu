use super::*;

#[tokio::test]
async fn join_leave_and_kick_record_faction_player_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'leader1', 'h', 30, 0, ?), (2, 'member2', 'h', 30, 0, ?), (3, 'member3', 'h', 30, 0, ?)")
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    for (uid, tok) in [(1, "tok_l1"), (2, "tok_m2"), (3, "tok_m3")] {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch() + 3600)")
            .bind(hash_session_token(tok))
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_user_session(tok.to_string(), uid, Utc::now().timestamp() + 3600);
    }

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let c_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(CreateFactionPayload { name: "木漏れ日藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(c_resp.status(), StatusCode::CREATED);

    let detail = |token: &str| {
        get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(1))
    };

    // member2 が参加して脱退
    assert_eq!(detail("tok_m2").await.status(), StatusCode::FORBIDDEN);
    let j2 = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m2"),
        Path(1),
    )
    .await;
    assert_eq!(j2.status(), StatusCode::OK);
    assert_eq!(detail("tok_m2").await.status(), StatusCode::OK);
    let l2 = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m2"),
        Path(1),
    )
    .await;
    assert_eq!(l2.status(), StatusCode::OK);
    assert_eq!(detail("tok_m2").await.status(), StatusCode::FORBIDDEN);

    // member3 が参加して追放
    let j3 = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m3"),
        Path(1),
    )
    .await;
    assert_eq!(j3.status(), StatusCode::OK);
    assert_eq!(detail("tok_m3").await.status(), StatusCode::OK);
    let k3 = kick_member(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Path(1),
        kick_payload(&state.pool, 1, 3).await,
    )
    .await;
    assert_eq!(k3.status(), StatusCode::OK);
    assert_eq!(detail("tok_m3").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(detail("tok_l1").await.status(), StatusCode::OK);

    let rows = sqlx::query(
        "SELECT user_id, username, faction_id, category, summary FROM player_logs ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    let summaries: Vec<(i64, String, String, String)> = rows
        .into_iter()
        .map(|r| {
            (
                r.get("user_id"),
                r.get("username"),
                r.get("category"),
                r.get("summary"),
            )
        })
        .collect();
    assert_eq!(
        summaries,
        vec![
            (1, "leader1".into(), "faction".into(), "(99, 1) に勢力「木漏れ日藩」を設立した（-1 AP / 保護期間 20 Tick）".into()),
            (2, "member2".into(), "faction".into(), "勢力「木漏れ日藩」に参加した".into()),
            (2, "member2".into(), "faction".into(), "勢力「木漏れ日藩」から脱退した".into()),
            (3, "member3".into(), "faction".into(), "勢力「木漏れ日藩」に参加した".into()),
            (3, "member3".into(), "faction".into(), "勢力「木漏れ日藩」から追放された（実行: leader1）".into()),
        ]
    );
}

#[tokio::test]
async fn get_player_logs_filters_visibility_scope_faction_search_and_pagination() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "alpha_u1", "tok_alpha_u1").await;
    let u2 = insert_test_user(&state.pool, "alpha_u2", "tok_alpha_u2").await;
    let u3 = insert_test_user(&state.pool, "beta_u3", "tok_beta_u3").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_alpha_u1"),
        Json(CreateFactionPayload { name: "蒼空藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '蒼空藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_alpha_u2"),
        Path(f1),
    )
    .await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_beta_u3"),
        Json(CreateFactionPayload { name: "紅蓮藩".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '紅蓮藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 勢力1の内部限定ログを追加
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "alpha_u1", f1, "faction", "alpha_u2 の権限を変更した（開戦）").with_visibility(LOG_VISIBILITY_FACTION),
    )
    .await;
    // 検索・ページネーション用の公開ログを追加
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "alpha_u2", f1, "territory", "(10, 20) の空き地を塗った (-1 AP)"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u3, "beta_u3", f2, "territory", "(30, 40) の空き地を塗った (-1 AP)"),
    ).await;

    let parse_logs = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 1) 未ログインは公開ログのみ（勢力限定ログは含まれない）
    let anon_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let anon_summaries: Vec<String> = anon_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(!anon_summaries.iter().any(|s| s.contains("権限を変更した")));

    // 2) 他勢力メンバーにも勢力1の限定ログは見えない
    let beta_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_beta_u3"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let beta_summaries: Vec<String> = beta_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(!beta_summaries.iter().any(|s| s.contains("権限を変更した")));

    // 3) 自勢力メンバーには勢力限定ログが見える
    let alpha_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let alpha_logs = alpha_json["logs"].as_array().unwrap();
    assert!(alpha_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("権限を変更した") && v["visibility"] == LOG_VISIBILITY_FACTION));
    assert!(alpha_logs.iter().all(|v| v["faction_id"] == f1));

    // 4) scope=mine とキーワード検索・ページネーション
    let mine_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(1),
                before_id: None,
                after_id: None,
                scope: Some("mine".into()),
                faction_id: None,
                q: Some("空き地".into()),
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(mine_json["logs"].as_array().unwrap().len(), 1);
    assert_eq!(mine_json["logs"][0]["username"], "alpha_u2");
    assert_eq!(mine_json["has_more"], false);

    // 5) 2件以上ある条件で limit=2 ページネーション確認
    let p1 = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u1"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(2),
                before_id: None,
                after_id: None,
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(p1["logs"].as_array().unwrap().len(), 2);
    assert_eq!(p1["has_more"], true);
    let cursor = p1["next_before_id"].as_i64().unwrap();
    let p2 = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u1"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(2),
                before_id: Some(cursor),
                after_id: None,
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(!p2["logs"].as_array().unwrap().is_empty());
    assert!(p2["logs"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["id"].as_i64().unwrap() < cursor));
}

#[tokio::test]
async fn leader_transfer_records_named_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "tr_l1", "tok_tr_l1").await;
    let m1 = insert_test_user(&state.pool, "tr_m1", "tok_tr_m1").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_l1"),
        Json(CreateFactionPayload { name: "東雲藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '東雲藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_m1"),
        Path(f1),
    )
    .await;
    let transfer_resp = transfer_faction_leader(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_l1"),
        Path(f1),
        Json(TransferLeaderPayload { target_user_id: m1 }),
    )
    .await;
    assert_eq!(transfer_resp.status(), StatusCode::OK);

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "勢力「東雲藩」の新リーダーに就任した"));
}

#[tokio::test]
async fn join_empty_faction_promotes_leader_with_notification_and_log() {
    check_leader_promotion(false).await;
    check_leader_promotion(true).await;
}

#[tokio::test]
async fn get_player_logs_matches_target_faction_id_and_after_id_and_admin_config_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "tf_u1", "tok_tf_u1").await;
    let u2 = insert_test_user(&state.pool, "tf_u2", "tok_tf_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tf_u1"),
        Json(CreateFactionPayload { name: "北星国".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '北星国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tf_u2"),
        Json(CreateFactionPayload { name: "南十字国".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '南十字国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 勢力1の内部限定ログ（勢力2には見えてはいけない）
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "tf_u1", f1, "faction", "内部権限を更新した").with_visibility(LOG_VISIBILITY_FACTION),
    )
    .await;

    // 勢力1が勢力2の領土を奪取した公開ログ（target_faction_id = f2）
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "tf_u1", f1, "territory", "(10, 10) の「南十字国」領土を奪った (-1 AP)").with_target(f2),
    )
    .await;

    let parse_logs = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 勢力2が scope=faction で取得すると、相手（勢力1）による奪取ログが含まれ、勢力1の限定ログは含まれない
    let f2_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tf_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let f2_logs = f2_json["logs"].as_array().unwrap();
    assert!(f2_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("南十字国」領土を奪った") && v["target_faction_id"] == f2));
    assert!(!f2_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("内部権限を更新した")));

    let latest_id = f2_logs[0]["id"].as_i64().unwrap();

    // 管理者設定変更（AP・コスト・ルール）を実行して system ログが増えること、after_id で差分取得できることを検証
    let adm_tok = "adm_cfg_tok".to_string();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(&adm_tok)
        .bind(Utc::now().to_rfc3339())
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session(adm_tok.clone(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(header::COOKIE, HeaderValue::from_str(&format!("seiryokuzu_admin_session={}", adm_tok)).unwrap());

    let modified_ap = crate::state::ApConfig {
        max_ap: 120,
        ..Default::default()
    };
    let modified_cost = crate::board::CostConfig {
        claim_cost: 2,
        ..Default::default()
    };
    let modified_rules = crate::board::GameRulesConfig {
        max_layers: 6,
        ..Default::default()
    };

    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 同一値の再送信 (No-op) では重複ログを記録しない
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin_update_cost_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_cost, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(modified_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let diff_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: Some("system".into()),
                limit: Some(50),
                before_id: None,
                after_id: Some(latest_id),
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let diff_summaries: Vec<String> = diff_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(diff_summaries.len(), 3);
    let ap_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("AP 設定を変更した"))
        .expect("AP設定変更ログが存在すること");
    assert_eq!(
        ap_log,
        &format!(
            "AP 設定を変更した（上限 {} AP → 120 AP）",
            crate::state::ApConfig::default().max_ap
        )
    );
    let cost_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("コスト設定を変更した"))
        .expect("コスト設定変更ログが存在すること");
    assert_eq!(
        cost_log,
        &format!(
            "コスト設定を変更した（空き地 {} AP → 2 AP）",
            crate::board::CostConfig::default().claim_cost
        )
    );
    let rules_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("ゲームルールを変更した"))
        .expect("ゲームルール変更ログが存在すること");
    assert_eq!(
        rules_log,
        &format!(
            "ゲームルールを変更した（最大層数 {} 層 → 6 層）",
            crate::board::GameRulesConfig::default().max_layers
        )
    );

    // 全登録プレイヤーへ「システム」カテゴリ (kind = "info") でログと同一のメッセージが通知永続化されていること
    // （同一値再送信の No-op では重複通知されない）
    let season_id = state.current_season_id();
    for uid in [u1, u2] {
        let (notifs, _) = crate::db::list_user_notifications(&state.pool, season_id, uid, 60)
            .await
            .unwrap();
        let config_notifs: Vec<(&str, &str, &str)> = notifs
            .iter()
            .filter(|n| n.kind == "info")
            .map(|n| (n.kind.as_str(), n.title.as_str(), n.message.as_str()))
            .collect();
        assert_eq!(config_notifs.len(), 3);
        assert!(config_notifs.contains(&("info", "AP設定変更", ap_log.as_str())));
        assert!(config_notifs.contains(&("info", "コスト設定変更", cost_log.as_str())));
        assert!(config_notifs.contains(&("info", "ゲームルール変更", rules_log.as_str())));
    }
}

#[tokio::test]
async fn reject_log_hidden_after_manager_demotion_and_leave() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "rj_leader", "tok_rj_leader").await;
    let vice = insert_test_user(&state.pool, "rj_vice", "tok_rj_vice").await;
    let applicant = insert_test_user(&state.pool, "rj_app", "tok_rj_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_leader"),
        Json(CreateFactionPayload { name: "拒否検証国".into(), color_id: 5, x: Some(99), y: Some(5), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '拒否検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_vice"),
        Path(fid),
    )
    .await;
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_leader"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: None,
        }),
    )
    .await;

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_app"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(applicant)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        reject_join_request(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let has_reject_log = |json: &serde_json::Value| -> bool {
        json["logs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["summary"].as_str().unwrap().contains("参加申請を拒否した"))
    };

    // 権限保持中は操作者本人（副主）にも拒否ログが見える
    let before_demote = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(has_reject_log(&before_demote));

    // 権限を剥奪すると、実行者本人であっても scope=faction / scope=mine の両方で拒否ログが非公開になる
    // テスト内で連続権限変更を行うため、権限変更クールダウンをリセットする
    state.faction_perm_cooldown.clear();
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for sc in ["faction", "mine"] {
        let after_demote = parse(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_rj_vice"),
                axum::extract::Query(LogsQuery {
                    category: None,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope: Some(sc.into()),
                    faction_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        assert!(!has_reject_log(&after_demote), "権限剥奪後は {} でも非公開になるべき", sc);
    }

    // 脱退後も scope=mine / scope=all で拒否ログは見えない
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for sc in ["mine", "all"] {
        let after_leave = parse(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_rj_vice"),
                axum::extract::Query(LogsQuery {
                    category: None,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope: Some(sc.into()),
                    faction_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        assert!(!has_reject_log(&after_leave), "脱退後は {} でも非公開になるべき", sc);
    }

    // 現リーダーは引き続き拒否ログ・申請送信ログの両方を閲覧でき、申請者本人は申請送信ログのみ閲覧できる
    let leader_json = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(has_reject_log(&leader_json));

    let app_json = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_app"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("mine".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(app_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("参加申請を送信した")));
    assert!(!has_reject_log(&app_json));
}

#[tokio::test]
async fn player_and_admin_logs_support_visibility_order_asc_union_validation_and_search_limit() {
    let state = log_search_burst_test_state().await;

    let u1 = insert_test_user(&state.pool, "ord_u1", "tok_ord_u1").await;
    let u2 = insert_test_user(&state.pool, "ord_u2", "tok_ord_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ord_u1"),
        Json(CreateFactionPayload { name: "順風国".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '順風国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ord_u2"),
        Json(CreateFactionPayload { name: "逆風国".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '逆風国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session("adm_ord_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ord_tok"));

    // デバッグ勢力一括生成が player_logs に記録されること
    let seed_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(1),
            members_per_faction: Some(1),
            initial_ap: Some(30),
            place_initial_core: Some(false),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(seed_resp.status(), StatusCode::OK);
    let seed_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%デバッグ勢力を%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(seed_logs.len(), 1);

    // 各公開範囲および UNION 経路検証用ログを挿入
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "ord_u1", f1, "faction", "勢力限定ログA").with_visibility(LOG_VISIBILITY_FACTION),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "ord_u2", f1, "faction", "申請送信ログB").with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "ord_u1", f1, "faction", "拒否操作ログC").with_visibility(LOG_VISIBILITY_FACTION_MANAGER_ONLY),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "ord_u2", f2, "territory", "(5, 5) の「順風国」領土を奪った").with_target(f1),
    ).await;

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 不正クエリパラメータは 400 Bad Request
    assert_eq!(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                scope: Some("invalid".into()), faction_id: None, q: None, order: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                scope: None, faction_id: None, q: None, order: Some("sideways".into()),
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                faction_id: None, visibility: Some("bad_vis".into()), season_id: None, q: None, order: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                faction_id: None, visibility: None, season_id: None, q: None, order: Some("bad_ord".into()),
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );

    // admin_get_logs: visibility=manager で visibility 2, 3 のみ返り、visibility フィールドが付与されること
    let mgr_json = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: Some(50), before_id: None, after_id: None,
                faction_id: Some(f1), visibility: Some("manager".into()), season_id: Some(1), q: None, order: None,
            }),
        ).await,
    ).await;
    let mgr_logs = mgr_json["logs"].as_array().unwrap();
    assert_eq!(mgr_logs.len(), 2);
    assert!(mgr_logs.iter().all(|v| matches!(v["visibility"].as_i64(), Some(2) | Some(3))));

    // scope=faction (UNION経路) + order=asc + next_after_id によるページングと重複なし確認
    let asc_p1 = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ord_u1"),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(3), before_id: None, after_id: None,
                scope: Some("faction".into()), faction_id: None, q: None, order: Some("asc".into()),
            }),
        ).await,
    ).await;
    assert_eq!(asc_p1["has_more"], true);
    let next_after = asc_p1["next_after_id"].as_i64().unwrap();
    let asc_p2 = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ord_u1"),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(10), before_id: None, after_id: Some(next_after),
                scope: Some("faction".into()), faction_id: None, q: None, order: Some("asc".into()),
            }),
        ).await,
    ).await;
    let mut all_ids: Vec<i64> = asc_p1["logs"].as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect();
    let p2_ids: Vec<i64> = asc_p2["logs"].as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect();
    all_ids.extend(p2_ids);
    // 設立(0), 限定A(1), 申請B(2), 拒否C(3), target奪取(0) の5件が厳密昇順かつ重複なし
    assert_eq!(all_ids.len(), 5);
    assert!(all_ids.windows(2).all(|w| w[0] < w[1]));
    assert!(asc_p2["logs"].as_array().unwrap().iter().any(|v| v["target_faction_id"] == f1));

    // 矛盾範囲 (before_id <= after_id + 1) は早期空返却
    let empty_range = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(50), before_id: Some(6), after_id: Some(5),
                scope: None, faction_id: None, q: None, order: None,
            }),
        ).await,
    ).await;
    assert!(empty_range["logs"].as_array().unwrap().is_empty());
    assert_eq!(empty_range["has_more"], false);

    // q 検索専用レートリミット（別IPで検証：バースト8超過の9回目で 429、qなしは 200）
    let search_addr: SocketAddr = "10.0.0.99:12345".parse().unwrap();
    for i in 0..8 {
        let r = get_player_logs(
            ConnectInfo(search_addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(10), before_id: None, after_id: None,
                scope: None, faction_id: None, q: Some("順風".into()), order: None,
            }),
        ).await;
        assert_eq!(r.status(), StatusCode::OK, "検索 {} 回目は成功すべき", i + 1);
    }
    let limited = get_player_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: None, limit: Some(10), before_id: None, after_id: None,
            scope: None, faction_id: None, q: Some("順風".into()), order: None,
        }),
    ).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let normal_read = get_player_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: None, limit: Some(10), before_id: None, after_id: None,
            scope: None, faction_id: None, q: None, order: None,
        }),
    ).await;
    assert_eq!(normal_read.status(), StatusCode::OK);
}

#[tokio::test]
async fn logs_endpoints_validate_category_and_admin_search_rate_limit_and_public_log_broadcast() {
    let state = log_search_burst_test_state().await;

    let u_solo = insert_test_user(&state.pool, "solo_log_u", "tok_solo_log").await;
    state.cache_admin_session(
        "adm_log_chk_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_log_chk_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 無効な category 指定は player / admin ともに 400 Bad Request
    let bad_player_cat = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: Some("unknown".into()),
            limit: Some(10),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(bad_player_cat.status(), StatusCode::BAD_REQUEST);

    let bad_admin_cat = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("invalid_cat".into()),
            limit: Some(10),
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
    assert_eq!(bad_admin_cat.status(), StatusCode::BAD_REQUEST);

    // 2) admin_get_logs の q 検索専用レートリミット（9回目で 429、qなしは 200）
    let search_addr: SocketAddr = "10.0.0.123:12345".parse().unwrap();
    for i in 0..8 {
        let r = admin_get_logs(
            ConnectInfo(search_addr),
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
                q: Some("検索語".into()),
                order: None,
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK, "管理者検索 {} 回目は成功すべき", i + 1);
    }
    let adm_limited = admin_get_logs(
        ConnectInfo(search_addr),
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
            q: Some("検索語".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(adm_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let adm_plain = admin_get_logs(
        ConnectInfo(search_addr),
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
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(adm_plain.status(), StatusCode::OK);

    // 3) 個別AP付与（監査ログ専用）は public_log_updated を配信せず、無所属ユーザー削除では配信される
    let mut bcast_rx = state.broadcast_tx.subscribe();
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(u_solo),
                amount: 5,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "個別AP付与（apカテゴリ・監査ログ専用）では public_log_updated をブロードキャストしないべきです"
    );

    let del_payload = delete_user_payload(&state, u_solo).await;
    assert_eq!(
        admin_delete_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(u_solo),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev3: serde_json::Value =
        serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev3["type"], "public_log_updated");
}

#[tokio::test]
async fn log_search_semaphore_returns_429_when_saturated() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // セマフォを全枠占有した状態でキーワード付きログ検索を実行
    let _permits = state.log_search_sem.acquire_many(6).await.unwrap();
    let resp = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: None,
            limit: Some(10),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: Some("test".to_string()),
            order: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn get_player_logs_returns_viewer_identity_for_guest_authenticated_and_early_empty_responses() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'leader', 'h', 30, 1, ?), (2, 'member', 'h', 30, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 0, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    for (uid, tok) in [(1, "tok_viewer_leader"), (2, "tok_viewer_member")] {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch() + 3600)")
            .bind(hash_session_token(tok))
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_user_session(tok.to_string(), uid, Utc::now().timestamp() + 3600);
    }

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let fetch = |headers: HeaderMap, query: LogsQuery| {
        let state = state.clone();
        async move {
            let resp = get_player_logs(
                ConnectInfo(addr),
                State(state),
                headers,
                axum::extract::Query(query),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        }
    };

    // ゲスト
    let guest_json = fetch(
        HeaderMap::new(),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(guest_json["viewer_user_id"], serde_json::Value::Null);
    assert_eq!(guest_json["viewer_faction_id"], 0);
    assert_eq!(guest_json["viewer_can_manage_members"], false);

    // 勢力主（通常応答 & 早期空応答）
    let leader_json = fetch(
        auth_headers("tok_viewer_leader"),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(leader_json["viewer_user_id"], 1);
    assert_eq!(leader_json["viewer_faction_id"], 1);
    assert_eq!(leader_json["viewer_can_manage_members"], true);

    let early_empty_json = fetch(
        auth_headers("tok_viewer_leader"),
        LogsQuery { category: None, limit: Some(10), before_id: Some(10), after_id: Some(10), scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(early_empty_json["viewer_user_id"], 1);
    assert_eq!(early_empty_json["viewer_faction_id"], 1);
    assert_eq!(early_empty_json["viewer_can_manage_members"], true);

    // 一般メンバー
    let member_json = fetch(
        auth_headers("tok_viewer_member"),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(member_json["viewer_user_id"], 2);
    assert_eq!(member_json["viewer_faction_id"], 1);
    assert_eq!(member_json["viewer_can_manage_members"], false);
}

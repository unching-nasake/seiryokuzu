use super::*;

#[tokio::test]
async fn admin_grant_ap_clamps_delta_and_ap_config_emits_event_and_delete_orders_events() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 4;
    board.cells[idx].layers = 1;
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "u_ap_cl", "tok_ap_cl").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cl"),
        Json(CreateFactionPayload { name: "順序検証国".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '順序検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_ord_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ord_tok"));

    let (tx_u, mut rx_u) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u1, "tok_ap_cl".to_string(), tx_u);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 個別 AP 加算で max_ap (10000) を超える 15000 を指定 -> delta は 10000 にクランプされる
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(u1),
                amount: 15000,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_ap: serde_json::Value = serde_json::from_slice(&rx_u.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_ap["type"], "ap_granted");
    assert_eq!(ev_ap["delta"], 10000);

    // 2) AP設定更新で ap_config_updated がブロードキャストされる
    while bcast_rx.try_recv().is_ok() {}
    let mut next_cfg = state.current_ap_config();
    let prev_max_ap = next_cfg.max_ap;
    next_cfg.max_ap = 120;
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: next_cfg, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_cfg: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_cfg["type"], "ap_config_updated");
    assert_eq!(ev_cfg["ap_config"]["max_ap"], 120);
    assert_eq!(
        ev_cfg["summary"],
        format!("AP設定変更（上限 {} AP → 120 AP）", prev_max_ap)
    );

    // 3) 勢力削除で faction_deleted が重要イベントチャネル、セル差分が差分チャネルへブロードキャストされる
    while bcast_rx.try_recv().is_ok() {}
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();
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
    let first_frame = bcast_rx.try_recv().unwrap();
    assert_eq!(first_frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev_del: serde_json::Value = serde_json::from_slice(&first_frame[1..]).unwrap();
    assert_eq!(ev_del["type"], "faction_deleted");
    let second_frame = bcast_diff_rx.try_recv().unwrap();
    assert_eq!(second_frame.first(), Some(&crate::protocol::OP_SERVER_CELL_DIFF));
}

#[tokio::test]
async fn admin_update_ap_config_clamps_users_to_effective_max_ap_during_endgame_boost() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    // Tick 9/10（残り10% <= 20%）で終盤ブースト発動中
    *state.manual_tick_offset.write() = 9;

    let u1 = insert_test_user(&state.pool, "u_boost_clamp", "tok_bc").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(u1)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_bc_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_bc_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut cfg = state.current_ap_config();
    for phase in [SeasonPhase::Preparation, SeasonPhase::Frozen, SeasonPhase::Active] {
        *state.phase_override.write() = Some(phase);
        cfg.refill_max += 1;
        let resp = admin_update_ap_config(
            ConnectInfo(addr), State(state.clone()), adm_headers.clone(),
            Json(AdminConfigUpdate { config: cfg, patch: None }),
        ).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
            .bind(u1).fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap, 180, "補充量の変更で上限超過分を失わない");
    }
    let mut bcast_rx = state.broadcast_tx.subscribe();
    cfg.initial_ap = 30;
    cfg.max_ap = 80; // 終盤ブースト中でも AP 上限は倍率適用されないため実効上限は 80
    cfg.endgame_threshold_pct = 20;
    cfg.endgame_ap_multiplier = 2.0;

    let resp = admin_update_ap_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminConfigUpdate { config: cfg, patch: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ap_after, 80,
        "終盤ブースト中の AP 設定変更でも設定上限 80 でクランプされるべきです"
    );

    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "ap_config_updated");
    assert_eq!(ev["effective_max_ap"], 80);
    assert_eq!(ev["endgame_boost"], true);
}

#[tokio::test]
async fn admin_delete_user_and_rules_auto_freeze_and_negative_season_logs_work() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 5;

    let _leader = insert_test_user(&state.pool, "du_l", "tok_du_l").await;
    let member = insert_test_user(&state.pool, "du_m", "tok_du_m").await;
    let solo = insert_test_user(&state.pool, "du_s", "tok_du_s").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_du_l"),
        Json(CreateFactionPayload { name: "監査国".into(), color_id: 7, x: Some(99), y: Some(7), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '監査国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_du_m"),
        Path(fid),
    )
    .await;

    state.cache_admin_session("adm_du_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_du_tok"));

    let member_payload = delete_user_payload(&state, member).await;
    assert_eq!(
        admin_delete_user(ConnectInfo(addr), State(state.clone()), adm_headers.clone(), Path(member), member_payload)
            .await
            .status(),
        StatusCode::OK
    );
    let solo_payload = delete_user_payload(&state, solo).await;
    assert_eq!(
        admin_delete_user(ConnectInfo(addr), State(state.clone()), adm_headers.clone(), Path(solo), solo_payload)
            .await
            .status(),
        StatusCode::OK
    );

    // 手動開催中の経過Tickより少なくなるようTick間隔を延ばす。
    *state.manual_tick_offset.write() = 31;
    let mut freeze_rules = state.current_game_rules();
    freeze_rules.tick_interval_minutes = 1440;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(freeze_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "ユーザー「du_m」削除（所属:「監査国」）"));
    assert!(summaries.iter().any(|s| s == "ユーザー「du_s」削除"));
    assert!(summaries.iter().any(|s| s == "最大T到達により凍結フェーズへ移行"));

    // 別シーズン(season_id=2)ログがある状態で season_id=-5 を指定しても 0 正規化＆降順になることを検証
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 0, "システム", 0, "system", "シーズン2開始"),
    ).await;
    let resp = admin_get_logs(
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
            season_id: Some(-5),
            q: None,
            order: None,
        }),
    )
    .await;
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["season_id"], 0);
    let seasons: Vec<i64> = json["available_seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!(seasons, vec![2, 1]);
}

#[tokio::test]
async fn assimilation_max_distance_admin_validation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 管理者 API バリデーション（0 / 50 は許可、51 は 400）
    state.cache_admin_session(
        "adm_assim_dist_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_assim_dist_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut invalid_rules = crate::board::GameRulesConfig::default();
    invalid_rules.assimilation_max_distance = 51;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(invalid_rules),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut unlimited_rules = crate::board::GameRulesConfig::default();
    unlimited_rules.assimilation_max_distance = 0;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(unlimited_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().assimilation_max_distance, 0);

    let mut max_rules = crate::board::GameRulesConfig::default();
    max_rules.assimilation_max_distance = 50;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(max_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().assimilation_max_distance, 50);
}

#[tokio::test]
async fn disabling_recolor_penalties_resets_idle_users_on_both_settings_routes() {
    use crate::auth::{AdaptiveRateLimitResult::{Allowed, RejectedNormal, RejectedStrict}, AdaptiveRateLimiter};
    use std::time::{Duration, Instant};

    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let mut st = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    st.recolor_limiter = AdaptiveRateLimiter::new_for_test(8.0, 8.0, 2.0, 1.0, Duration::from_secs(300));
    st.game_rules.write().recolor_penalty_threshold = 2;
    let state = Arc::new(st);
    let token = crate::auth::generate_session_token();
    state.cache_admin_session(token.clone(), state.config.admin_id.clone(), Utc::now().timestamp() + 3600).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_str(&token).unwrap());
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for bulk in [false, true] {
        let now = Instant::now();
        let attempt = |key: &str, offset| {
            let rules = state.current_game_rules();
            state.recolor_limiter.check_and_consume_at(
                key, rules.recolor_penalty_threshold, Duration::from_secs(600),
                now + Duration::from_secs(offset),
            )
        };
        let partial = format!("partial-{bulk}");
        let active = format!("active-{bulk}");
        assert_eq!(attempt(&partial, 0), Allowed);
        assert_eq!(attempt(&active, 0), Allowed);
        assert_eq!(attempt(&active, 0), Allowed);
        assert_eq!(attempt(&active, 0), RejectedStrict);

        // 無効期間には操作せず、再度有効にする。
        for threshold in [0, 2] {
            let mut rules = state.current_game_rules();
            rules.recolor_penalty_threshold = threshold;
            let response = if bulk {
                admin_update_all_config(
                    ConnectInfo(addr), State(state.clone()), headers.clone(),
                    Json(AdminUpdateAllConfigPayload {
                        ap_config: state.current_ap_config(),
                        cost_config: state.current_cost_config(),
                        game_rules: rules,
                        ap_config_patch: None,
                        cost_config_patch: None,
                        game_rules_patch: None,
                        point_unit: None,
                        expected_point_unit: None,
                    }),
                ).await
            } else {
                admin_update_rules_config(
                    ConnectInfo(addr), State(state.clone()), headers.clone(), Json(rules),
                ).await
            };
            assert_eq!(response.status(), StatusCode::OK);
        }
        // 無効化自体では通常の操作枠を補充しない。
        assert_eq!(attempt(&active, 0), RejectedNormal);
        for key in [&partial, &active] {
            assert_eq!(attempt(key, 1), Allowed);
            assert_eq!(attempt(key, 1), Allowed);
            assert_eq!(attempt(key, 1), RejectedStrict);
        }
    }
}

#[tokio::test]
async fn admin_update_rules_config_rejects_zero_initial_core_quota_and_accepts_one() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_core_quota_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_core_quota_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut zero_rules = crate::board::GameRulesConfig::default();
    zero_rules.initial_core_quota = 0;
    let zero_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(zero_rules),
    )
    .await;
    assert_eq!(zero_resp.status(), StatusCode::BAD_REQUEST);

    let mut min_rules = crate::board::GameRulesConfig::default();
    min_rules.initial_core_quota = 1;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(min_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().initial_core_quota, 1);
}

#[tokio::test]
async fn admin_update_rules_config_validates_encirclement_capture_ticks() {
    let mut rules = crate::board::GameRulesConfig::default();
    assert_eq!(rules.encirclement_capture_ticks, 10);
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 0;
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 100;
    assert!(rules.validate().is_ok());

    rules.encirclement_capture_ticks = 101;
    assert!(rules.validate().is_err());
}

#[tokio::test]
async fn admin_update_rules_config_rejects_max_layers_overflowing_cost_config() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 30層では妥当だが100層では 65,535 AP を超過するコスト設定
    *state.cost_config.write() = crate::board::CostConfig {
        claim_cost: 20,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 40.0,
        core_distance_threshold: 15,
        core_distance_step: 10,
        core_distance_rate: 1.0,
        ..Default::default()
    };

    state.cache_admin_session(
        "adm_cost_layers_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(
        "x-admin-token",
        HeaderValue::from_static("adm_cost_layers_tok"),
    );
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 100層への引き上げは現在のコスト設定で上限超過するため拒否される
    let mut over_rules = crate::board::GameRulesConfig::default();
    over_rules.max_layers = crate::board::MAX_LAYERS_LIMIT;
    let bad_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(over_rules),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_game_rules().max_layers, crate::board::MAX_LAYERS);

    // コスト設定が耐えられる30層以内でのルール更新は許可される
    let mut ok_rules = crate::board::GameRulesConfig::default();
    ok_rules.max_layers = 30;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(ok_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 30);
}

#[tokio::test]
async fn admin_update_rules_config_allows_unrelated_update_for_legacy_cost_at_83_layers_and_rejects_raise_or_cost_save() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 旧上限（999マス）では 83 層で妥当だが、海越え上限（1,998マス）では 83 層で 65,630 AP > 65,535 AP となるコスト設定
    let legacy_cost = crate::board::CostConfig {
        claim_cost: 50,
        reinforce_cost: 1,
        enemy_normal_multiplier: 1.0,
        enemy_core_multiplier: 11.0,
        core_distance_threshold: 0,
        core_distance_step: 1,
        core_distance_rate: 10.0,
        ..Default::default()
    };
    assert!(legacy_cost.validate_legacy_persisted().is_ok());
    assert!(legacy_cost.validate_legacy_for_max_layers(83).is_ok());
    assert!(legacy_cost.validate_for_max_layers(83).is_err());

    *state.cost_config.write() = legacy_cost;
    {
        let mut rules = state.game_rules.write();
        rules.max_layers = 83;
    }

    state
        .cache_admin_session(
            "adm_legacy_cost_83_tok".to_string(),
            "admin".to_string(),
            Utc::now().timestamp() + 3600,
        )
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(
        "x-admin-token",
        HeaderValue::from_static("adm_legacy_cost_83_tok"),
    );
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();

    // 1. 最大層数(83)を変えない無関係なルール更新は成功すること
    let mut unrelated_rules = state.current_game_rules();
    unrelated_rules.initial_core_quota = 250;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(unrelated_rules),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 83);
    assert_eq!(state.current_game_rules().initial_core_quota, 250);

    // 2. 最大層数の引き上げ(83 -> 84)は新基準で拒否されること
    let mut raised_rules = state.current_game_rules();
    raised_rules.max_layers = 84;
    let raise_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(raised_rules),
    )
    .await;
    assert_eq!(raise_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_game_rules().max_layers, 83);

    // 3. 新基準を超えるコスト設定の新規保存・再保存は拒否されること
    let cost_resp = admin_update_cost_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminConfigUpdate { config: legacy_cost, patch: None }),
    )
    .await;
    assert_eq!(cost_resp.status(), StatusCode::BAD_REQUEST);

    // 4. 一括保存でコスト未編集（空パッチ）なら AP・外交の変更は成功すること
    let orig_ap = state.current_ap_config();
    let orig_rules = state.current_game_rules();
    let mut next_ap = orig_ap;
    next_ap.max_ap = orig_ap.max_ap - 10;
    let mut next_rules = orig_rules;
    next_rules.ceasefire_duration_ticks = orig_rules.ceasefire_duration_ticks + 5;
    let mut ap_changes = serde_json::Map::new();
    ap_changes.insert("max_ap".to_string(), serde_json::json!(next_ap.max_ap));
    let mut ap_base = serde_json::Map::new();
    ap_base.insert("max_ap".to_string(), serde_json::json!(orig_ap.max_ap));
    let mut rules_changes = serde_json::Map::new();
    rules_changes.insert(
        "ceasefire_duration_ticks".to_string(),
        serde_json::json!(next_rules.ceasefire_duration_ticks),
    );
    let mut rules_base = serde_json::Map::new();
    rules_base.insert(
        "ceasefire_duration_ticks".to_string(),
        serde_json::json!(orig_rules.ceasefire_duration_ticks),
    );
    let all_ok = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: next_ap,
            cost_config: legacy_cost,
            game_rules: next_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: ap_changes,
                base: ap_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: rules_changes,
                base: rules_base,
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(all_ok.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().max_ap, next_ap.max_ap);
    assert_eq!(
        state.current_game_rules().ceasefire_duration_ticks,
        next_rules.ceasefire_duration_ticks
    );
    assert_eq!(state.current_cost_config(), legacy_cost);

    // 5. 一括保存で実際のコスト変更を含む場合は拒否され、AP・ルールも部分適用されないこと
    let saved_ap = state.current_ap_config();
    let saved_rules = state.current_game_rules();
    let mut reject_ap = saved_ap;
    reject_ap.max_ap = saved_ap.max_ap - 20;
    let mut bad_cost_changes = serde_json::Map::new();
    bad_cost_changes.insert("claim_cost".to_string(), serde_json::json!(51));
    let mut bad_cost_base = serde_json::Map::new();
    bad_cost_base.insert("claim_cost".to_string(), serde_json::json!(50));
    let mut rej_ap_changes = serde_json::Map::new();
    rej_ap_changes.insert("max_ap".to_string(), serde_json::json!(reject_ap.max_ap));
    let mut rej_ap_base = serde_json::Map::new();
    rej_ap_base.insert("max_ap".to_string(), serde_json::json!(saved_ap.max_ap));
    let all_cost_rej = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: reject_ap,
            cost_config: legacy_cost,
            game_rules: saved_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: rej_ap_changes.clone(),
                base: rej_ap_base.clone(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: bad_cost_changes,
                base: bad_cost_base,
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(all_cost_rej.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config().max_ap, saved_ap.max_ap);
    assert_eq!(state.current_cost_config(), legacy_cost);

    // 6. 一括保存でコスト未編集でも層数引き上げ(83 -> 84)は拒否され、AP も部分適用されないこと
    let mut raise_changes = serde_json::Map::new();
    raise_changes.insert("max_layers".to_string(), serde_json::json!(84));
    let mut raise_base = serde_json::Map::new();
    raise_base.insert("max_layers".to_string(), serde_json::json!(83));
    let all_raise_rej = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: reject_ap,
            cost_config: legacy_cost,
            game_rules: saved_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: rej_ap_changes,
                base: rej_ap_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: raise_changes,
                base: raise_base,
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(all_raise_rej.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config().max_ap, saved_ap.max_ap);
    assert_eq!(state.current_game_rules().max_layers, 83);
}

#[tokio::test]
async fn admin_update_rules_config_disabling_encirclement_clears_state_and_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    for y in 7..=9usize {
        for x in 6..=8usize {
            let idx = board.idx(x, y);
            if x == 7 && y == 8 {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
            }
        }
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at)
         VALUES (1, 1, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let idx1 = board.idx(7, 8);
    board.cell_encirclement.insert(
        idx1,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );
    board.record_encirclement_cleared(board.idx(1, 1));
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let ip: SocketAddr = "198.51.100.78:12345".parse().unwrap();

    // キャッシュを温める
    let resp_before = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_before.status(), StatusCode::OK);
    let body_before = axum::body::to_bytes(resp_before.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_before: serde_json::Value = serde_json::from_slice(&body_before).unwrap();
    assert_eq!(json_before["cells"], serde_json::json!([[idx1, 2, 3]]));

    // 包囲陥落のみ無効化しても補給切れ消滅が有効なら経過カウントは保持される
    let mut enc_only_off = state.current_game_rules();
    enc_only_off.encirclement_capture_ticks = 0;
    apply_rules_config_change_at(&state, enc_only_off, chrono::Utc::now())
        .await
        .unwrap();
    assert!(!state.board.read().cell_encirclement.is_empty());

    // 包囲陥落と補給切れ消滅を両方無効化（0）するとメモリ・DB・キャッシュすべて即時クリアされる
    let mut next_rules = state.current_game_rules();
    next_rules.encirclement_capture_ticks = 0;
    next_rules.supply_cut_abandon_ticks = 0;
    apply_rules_config_change_at(&state, next_rules, chrono::Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert!(b.cell_encirclement.is_empty());
        assert!(b.take_encirclement_cleared_cells().is_empty());
    }
    let db_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(db_count, 0);

    let resp_after = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp_after.status(), StatusCode::OK);
    let body_after = axum::body::to_bytes(resp_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_after: serde_json::Value = serde_json::from_slice(&body_after).unwrap();
    assert_eq!(json_after["cells"], serde_json::json!([]));
}

#[tokio::test]
async fn dev_clamp_resync_boundary() {
    use std::sync::atomic::Ordering::Acquire;
    for count in [4_001, 12_000, 12_001] {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(17);
        let mut board = Board::from_terrain(1000, 500, &vec![1u8; 500_000]);
        for cell in &mut board.cells[..count] {
            cell.faction_id = 1;
            cell.layers = 1;
        }
        board.cell_development[..count].fill(5);
        let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
        let mut events = state.broadcast_tx.subscribe();
        let mut diffs = state.broadcast_diff_tx.subscribe();
        let board_ver = state.snapshot_version.load(Acquire);
        let mut rules = state.current_game_rules();
        rules.max_development = 3;
        apply_rules_config_change_at(&state, rules, Utc::now()).await.unwrap();
        assert_eq!(state.snapshot_version.load(Acquire), board_ver);
        assert!(state.board.read().cell_development[..count].iter().all(|&d| d == 3));
        let mut frames = 0;
        while let Ok(frame) = diffs.try_recv() {
            assert_eq!(frame[0], crate::protocol::OP_SERVER_DEV_DIFF);
            assert_eq!(u32::from_le_bytes(frame[9..13].try_into().unwrap()), count as u32);
            assert_eq!(frame.len(), 13 + count * 5);
            frames += 1;
        }
        let mut resets = 0;
        while let Ok(frame) = events.try_recv() {
            if frame[0] != crate::protocol::OP_SERVER_EVENT_JSON { continue; }
            let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if event["type"] != "resync_required" { continue; }
            assert_eq!(event["scope"], "development");
            assert_eq!(event["board_version"], board_ver.to_string());
            assert_eq!(event["board_generation"], format!("1:{}", state.map_generation.load(Acquire)));
            assert_eq!(event["persistent_generation"], state.persistent_board_generation.load(Acquire).to_string());
            assert_eq!(event["dev_version"], state.dev_snapshot_version.load(Acquire));
            resets += 1;
        }
        assert_eq!((frames, resets), if count <= 12_000 { (1, 0) } else { (0, 1) });
    }
}

#[tokio::test]
async fn admin_update_point_unit_and_max_development_and_grant_cd_clamps() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(17);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 1;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    board.set_development_in_place(10, 10, 40);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("pt_unit_tok"))
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ap_grant_cooldown_ticks, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 1, 1, 8, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut admin_headers = HeaderMap::new();
    admin_headers.insert("x-admin-token", HeaderValue::from_static("pt_unit_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut rx = state.broadcast_tx.subscribe();
    let mut diff_rx = state.broadcast_diff_tx.subscribe();

    // 1) point_unit 更新・バリデーション・競合確認
    let bad = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "   ".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let ok = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "G".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(state.current_point_unit(), "G");
    let conflict = admin_update_point_unit(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdatePointUnitPayload {
            point_unit: "PT".into(),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let mut saw_unit_ev = false;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "point_unit_updated" {
                assert_eq!(ev["point_unit"], "G");
                saw_unit_ev = true;
            }
        }
    }
    assert!(saw_unit_ev);

    // season_status / admin_me に反映される
    let me_resp = admin_me(ConnectInfo(addr), State(state.clone()), admin_headers.clone()).await;
    let me_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(me_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(me_json["point_unit"], "G");

    // 2) max_development と point_ap_grant_cooldown_ticks の引き下げが盤面・DB・CDへ即時反映される
    let mut next_rules = state.current_game_rules();
    next_rules.max_development = 3;
    next_rules.point_ap_grant_cooldown_ticks = 3;
    let rules_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers,
        Json(next_rules),
    )
    .await;
    assert_eq!(rules_resp.status(), StatusCode::OK);
    assert_eq!(state.board.read().development_at(10, 10), 3);

    let cd: i64 =
        sqlx::query_scalar("SELECT ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cd, 3);

    let (restored, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.development_at(10, 10), 3);

    let mut saw_dev_clamp = false;
    while let Ok(frame) = diff_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_DEV_DIFF) {
            assert_eq!(frame[17], 3);
            saw_dev_clamp = true;
        }
    }
    assert!(saw_dev_clamp, "max_development クランプ時に OP_SERVER_DEV_DIFF が配信されること");
}

#[tokio::test]
async fn legacy_full_saves_preserve_omitted_ap_distribution_fields_and_allow_explicit_reset() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("dist_preserve_tok"))
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut admin_headers = HeaderMap::new();
    admin_headers.insert("x-admin-token", HeaderValue::from_static("dist_preserve_tok"));
    let addr: SocketAddr = "127.0.0.1:20099".parse().unwrap();

    // 1. まず 25,000 PT / 40 Tick を明示保存する
    let mut initial = state.current_game_rules();
    initial.point_ap_distribution_cost = 25_000;
    initial.point_ap_distribution_ticks = 40;
    let init_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(initial),
    )
    .await;
    assert_eq!(init_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    let full_rules_without_dist = |rules: &crate::board::GameRulesConfig, note_layer: u8| {
        let mut v = serde_json::to_value(rules).unwrap();
        let obj = v.as_object_mut().unwrap();
        obj.remove("point_ap_distribution_cost");
        obj.remove("point_ap_distribution_ticks");
        obj.insert("max_layers".into(), serde_json::json!(note_layer));
        v
    };

    // 2. ルール単独保存: 両項目省略で無関係項目変更 → 25,000 / 40 を保持
    let r_single_omit = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(full_rules_without_dist(&state.current_game_rules(), 7)),
    )
    .await;
    assert_eq!(r_single_omit.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 7);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    // 3. 一括保存: 両項目省略で無関係項目変更 → 25,000 / 40 を保持
    let r_all_omit = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": full_rules_without_dist(&state.current_game_rules(), 8),
        })),
    )
    .await;
    assert_eq!(r_all_omit.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 8);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 40);

    // 4. ルール単独保存: cost 省略 + ticks のみ明示 60 → cost は 25,000 維持、ticks は 60
    let mut partial_ticks = full_rules_without_dist(&state.current_game_rules(), 8);
    partial_ticks
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_ticks".into(), serde_json::json!(60));
    let r_single_partial = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(partial_ticks),
    )
    .await;
    assert_eq!(r_single_partial.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 25_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    // 5. 一括保存: ticks 省略 + cost のみ明示 30,000 → cost は 30,000、ticks は 60 維持
    let mut partial_cost = full_rules_without_dist(&state.current_game_rules(), 8);
    partial_cost
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_cost".into(), serde_json::json!(30_000));
    let r_all_partial = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": partial_cost,
        })),
    )
    .await;
    assert_eq!(r_all_partial.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 30_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    // 6. 明示的に既定値 (10,000 / 100) へ戻せること（両保存経路）
    let mut reset_single = full_rules_without_dist(&state.current_game_rules(), 8);
    reset_single
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_cost".into(), serde_json::json!(10_000));
    let r_reset_single = admin_update_rules_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(reset_single),
    )
    .await;
    assert_eq!(r_reset_single.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 10_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 60);

    let mut reset_all = full_rules_without_dist(&state.current_game_rules(), 8);
    reset_all
        .as_object_mut()
        .unwrap()
        .insert("point_ap_distribution_ticks".into(), serde_json::json!(100));
    let r_reset_all = admin_update_all_config_http_route(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers,
        Json(serde_json::json!({
            "ap_config": state.current_ap_config(),
            "cost_config": state.current_cost_config(),
            "game_rules": reset_all,
        })),
    )
    .await;
    assert_eq!(r_reset_all.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().point_ap_distribution_cost, 10_000);
    assert_eq!(state.current_game_rules().point_ap_distribution_ticks, 100);
}

#[tokio::test]
async fn create_faction_and_admin_max_ap_clamp_advance_ap_sync_versions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(crate::auth::hash_session_token("ap_ver_admin_tok"))
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&state.pool)
        .await
        .unwrap();
    let uid = super::super::helpers::insert_test_user(&state.pool, "founder_apv", "tok_apv").await;
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(uid, "tok_apv".to_string(), ws_tx);

    let addr: SocketAddr = "127.0.0.1:20100".parse().unwrap();
    let user_ver_before = state.user_ap_sync_versions.get(&uid).map(|v| *v).unwrap_or(0);
    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        super::super::helpers::auth_headers("tok_apv"),
        Json(CreateFactionPayload {
            name: "版検証勢力".into(),
            color_id: 1,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    let create_status = create_resp.status();
    let create_body = axum::body::to_bytes(create_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        create_status,
        StatusCode::CREATED,
        "body={}",
        String::from_utf8_lossy(&create_body)
    );
    let user_ver_after = state.user_ap_sync_versions.get(&uid).map(|v| *v).unwrap_or(0);
    assert!(
        user_ver_after > user_ver_before,
        "勢力設立で user_ap_sync_versions が進むべき"
    );
    let mut saw_ap_synced = false;
    while let Ok(frame) = ws_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "ap_synced" {
                assert_eq!(ev["ap_version"], user_ver_after);
                saw_ap_synced = true;
            }
        }
    }
    assert!(saw_ap_synced, "勢力設立で ap_synced イベントが通知されるべき");

    let mut admin_headers = HeaderMap::new();
    admin_headers.insert("x-admin-token", HeaderValue::from_static("ap_ver_admin_tok"));

    let global_before = state.global_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire);
    let mut lower_ap = state.current_ap_config();
    lower_ap.max_ap = lower_ap.max_ap - 10;
    let r1 = admin_update_ap_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminConfigUpdate {
            config: lower_ap,
            patch: None,
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::OK);
    let global_after_single = state.global_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire);
    assert!(
        global_after_single > global_before,
        "admin_update_ap_config の max_ap 引き下げで global_ap_sync_seq が進むべき"
    );

    let mut lower_ap2 = state.current_ap_config();
    lower_ap2.max_ap = lower_ap2.max_ap - 10;
    let r2 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: lower_ap2,
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::OK);
    let global_after_all = state.global_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire);
    assert!(
        global_after_all > global_after_single,
        "admin_update_all_config の max_ap 引き下げで global_ap_sync_seq が進むべき"
    );
}

#[tokio::test]
async fn admin_update_all_config_updates_point_unit_and_enforces_max_len_2() {
    let (state, headers, addr) = setup_phase_admin().await;
    let mut rx = state.broadcast_tx.subscribe();

    for unit in ["ポイント", "12345678", "PT"] {
        crate::db::save_setting(&state.pool, "point_unit", unit).await.unwrap();
        assert_eq!(crate::db::load_point_unit(&state.pool).await.unwrap(), unit);
    }
    crate::db::save_setting(&state.pool, "point_unit", "💰️").await.unwrap();

    // デフォルト「💰️」(2コードポイント) は許可、3文字は拒否
    assert!(crate::state::normalize_and_validate_point_unit("💰️").is_ok());
    assert!(crate::state::normalize_and_validate_point_unit("PT").is_ok());
    assert!(crate::state::normalize_and_validate_point_unit("PTS").is_err());

    let too_long = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: Some("PTS".into()),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(too_long.status(), StatusCode::BAD_REQUEST);

    let mut next_cost = state.current_cost_config();
    next_cost.claim_cost += 1;
    let conflict = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: next_cost,
            game_rules: state.current_game_rules(),
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: Some("PT".into()),
            expected_point_unit: Some("G".into()),
        }),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_point_unit(), "💰️");

    let ok = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: Some("PT".into()),
            expected_point_unit: Some("💰️".into()),
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(ok.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(body["point_unit"], "PT");
    assert_eq!(state.current_point_unit(), "PT");

    let mut saw_unit_ev = false;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "point_unit_updated" {
                assert_eq!(ev["point_unit"], "PT");
                saw_unit_ev = true;
            }
        }
    }
    assert!(saw_unit_ev);
}

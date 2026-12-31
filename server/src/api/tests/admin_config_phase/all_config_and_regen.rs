use super::*;

#[tokio::test]
async fn admin_debug_seed_factions_respects_frozen_phase_and_name_max_len() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.cache_admin_session(
        "adm_tok_seed".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let adm_headers = auth_headers("adm_tok_seed");
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 凍結フェーズでは 403 Forbidden
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let frozen_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(2),
            members_per_faction: Some(1),
            initial_ap: None,
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(frozen_resp.status(), StatusCode::FORBIDDEN);

    // Active フェーズ・max_len=4 では 4文字以内の名前で生成される
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.faction_name_max_len.store(4, Ordering::Release);
    let ok_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(2),
            members_per_faction: Some(1),
            initial_ap: None,
            place_initial_core: Some(true),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM factions")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|n| n.chars().count() <= 4));
}

#[tokio::test]
async fn admin_debug_rechecks_board_and_confirmed_ap_targets_before_writing() {
    let (state, headers, addr) = setup_phase_admin().await;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().max_ap = 100;
    let uid = insert_test_user(&state.pool, "new_player", "fixture_account").await;
    sqlx::query("UPDATE users SET ap = 20").execute(&state.pool).await.unwrap();
    let old = state.current_entity_generation().await.unwrap();
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    let current = state.current_entity_generation().await.unwrap();
    let grant = |body| admin_debug_grant_ap(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    let grant_body = serde_json::json!({
        "user_id": uid, "amount": 10, "mode": "add", "operation_id": "debug-board",
        "entity_generation": old,
    });
    assert_eq!(grant(grant_body.clone()).await.status(), StatusCode::CONFLICT);
    let switch = admin_debug_impersonate(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(serde_json::json!({
            "user_id": uid, "entity_generation": old,
        })).unwrap()),
    ).await;
    assert_eq!(switch.status(), StatusCode::CONFLICT);
    let seed = admin_debug_seed_factions(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(serde_json::json!({
            "faction_count": 1, "members_per_faction": 1, "entity_generation": old,
        })).unwrap()),
    ).await;
    assert_eq!(seed.status(), StatusCode::CONFLICT);
    let all = |count: i64, max_ap: i64| grant(serde_json::json!({
        "amount": max_ap, "mode": "set", "entity_generation": current,
        "expected_user_count": count, "expected_max_ap": max_ap,
    }));
    assert_eq!(all(0, 100).await.status(), StatusCode::CONFLICT);
    assert_eq!(all(1, 200).await.status(), StatusCode::CONFLICT);
    let balances = || sqlx::query_scalar::<_, i64>("SELECT ap FROM users").fetch_all(&state.pool);
    assert_eq!(balances().await.unwrap(), vec![20]);
    let mut valid = grant_body;
    valid["entity_generation"] = current.clone().into();
    valid["expected_max_ap"] = 100.into();
    assert_eq!(grant(valid.clone()).await.status(), StatusCode::OK);
    // 確定後に上限が変わっても同じ盤面の再照合は成功する。
    state.ap_config.write().max_ap = 200;
    assert_eq!(grant(valid.clone()).await.status(), StatusCode::OK);
    assert_eq!(balances().await.unwrap(), vec![30]);
    state.ap_config.write().max_ap = 100;
    assert_eq!(all(1, 100).await.status(), StatusCode::OK);
    assert_eq!(balances().await.unwrap(), vec![100]);
    // 同じIDの再送でも他の盤面の結果は返さない。
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    valid["entity_generation"] = state.current_entity_generation().await.unwrap().into();
    assert_eq!(grant(valid).await.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn admin_responses_return_the_committed_phase_and_rules_after_a_second_update() {
    let (state, headers, addr) = setup_phase_admin().await;
    // 保存タスクの通知後にHTTP応答の取得を保留し、別の管理者操作を先に完了させる。
    let mut events = state.broadcast_tx.subscribe();
    let prep = admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { entity_generation: Some(state.current_entity_generation().await.unwrap()), phase: "preparation".into() }),
    );
    tokio::pin!(prep);
    tokio::select! {
        biased;
        event = events.recv() => { event.unwrap(); }
        _ = &mut prep => panic!("準備への変更が通知されなかった"),
    }
    let due = state.current_prep_auto_start_at().unwrap();
    let frozen = admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { entity_generation: Some(state.current_entity_generation().await.unwrap()), phase: "frozen".into() }),
    ).await;
    assert_eq!(frozen.status(), StatusCode::OK);
    assert_eq!(state.current_phase_override(), Some(SeasonPhase::Frozen));
    let bytes = axum::body::to_bytes(prep.await.into_body(), usize::MAX).await.unwrap();
    let phase: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(phase["phase"], "preparation");
    assert_eq!(phase["phase_override"], "preparation");
    assert_eq!(phase["prep_auto_start_at"], due);

    let mut rules = state.current_game_rules();
    rules.max_ticks = 12;
    let mut events = state.broadcast_tx.subscribe();
    let first = admin_update_rules_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(), Json(rules),
    );
    tokio::pin!(first);
    tokio::select! {
        biased;
        event = events.recv() => { event.unwrap(); }
        _ = &mut first => panic!("ルール変更が通知されなかった"),
    }
    rules.max_ticks = 24;
    let second = admin_update_rules_config(
        ConnectInfo(addr), State(state.clone()), headers, Json(rules),
    ).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, 24);
    let bytes = axum::body::to_bytes(first.await.into_body(), usize::MAX).await.unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(saved["game_rules"]["max_ticks"], 12);
}

#[tokio::test]
async fn admin_regenerate_map_validates_island_and_lake_limits() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_isl_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", "adm_isl_tok".parse().unwrap());

    let parse = |resp: Response| async move {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    };

    // 1. 有効な島数上限 (4) が適用・保存・返却されること
    let (ok_status, ok_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 75,
                max_island_count: Some(4),
                max_lake_count: Some(0),
                max_lake_area_pct: 12,
                seed: Some(42),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(ok_body["map_params"]["max_island_count"], 4);
    assert_eq!(state.current_map_params().max_island_count, Some(4));
    assert_eq!(ok_body["map_params"]["max_lake_count"], 0);
    assert_eq!(ok_body["map_params"]["max_lake_area_pct"], 12);
    let legacy: AdminRegenerateMapPayload = serde_json::from_value(serde_json::json!({
        "width":250, "height":250, "land_ratio_pct":40, "continent_ratio_pct":80
    })).unwrap();
    assert_eq!(legacy.max_lake_area_pct, 5);
    assert_eq!(state.current_map_params().max_lake_count, Some(0));

    // 2. 大陸割合 100% 時は max_island_count が None に正規化されること
    let (norm_status, norm_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 100,
                max_island_count: Some(5),
                max_lake_count: Some(30),
                max_lake_area_pct: 5,
                seed: Some(99),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(norm_status, StatusCode::OK);
    assert!(norm_body["map_params"]["max_island_count"].is_null());
    assert_eq!(state.current_map_params().max_island_count, None);
    assert_eq!(norm_body["map_params"]["max_lake_count"], 30);
    assert_eq!(state.current_map_params().max_lake_count, Some(30));

    // 3. 島または湖の上限が範囲外なら 400 Bad Request になること
    for (max_island_count, max_lake_count, max_lake_area_pct) in [
        (Some(0), None, 5), (Some(31), None, 5), (None, Some(31), 5),
        (None, None, 0), (None, None, 21),
    ] {
        let (err_status, _) = parse(
            admin_regenerate_map(
                ConnectInfo(addr),
                State(state.clone()),
                headers.clone(),
                Json(AdminRegenerateMapPayload {
                    entity_generation: Some(state.current_entity_generation().await.unwrap()),
                    width: 250, height: 250,
                    land_ratio_pct: 40,
                    continent_ratio_pct: 80,
                    max_island_count,
                    max_lake_count,
                    max_lake_area_pct,
                    seed: Some(10),
                    require_empty_users: false,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(err_status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn admin_me_returns_user_count_and_regenerate_map_enforces_require_empty_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.cache_admin_session(
        "adm_empty_guard_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", "adm_empty_guard_tok".parse().unwrap());

    let parse = |resp: Response| async move {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    };

    // 1. 初期状態は user_count == 0
    let (me0_status, me0_body) = parse(
        admin_me(ConnectInfo(addr), State(state.clone()), headers.clone()).await,
    )
    .await;
    assert_eq!(me0_status, StatusCode::OK);
    assert_eq!(me0_body["user_count"], 0);
    let first_generation = me0_body["entity_generation"].as_str().unwrap().to_owned();

    // 2. アカウント0件なら require_empty_users = true で再生成成功
    let (ok0_status, ok0_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(first_generation.clone()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(111),
                require_empty_users: true,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ok0_status, StatusCode::OK);
    assert_eq!(ok0_body["ok"], true);
    assert_eq!(state.current_map_params().seed, 111);

    // 3. ユーザーを1件登録すると admin_me の user_count が 1 になる
    sqlx::query(
        "INSERT INTO users (username, password_hash, ap, created_at) VALUES ('alice', 'hash', 100, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let (me1_status, me1_body) = parse(
        admin_me(ConnectInfo(addr), State(state.clone()), headers.clone()).await,
    )
    .await;
    assert_eq!(me1_status, StatusCode::OK);
    assert_eq!(me1_body["user_count"], 1);

    // 4. ユーザーが存在するとき require_empty_users = true は 409 Conflict で拒否され、データも残存する
    let (conflict_status, _) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers.clone(),
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(222),
                require_empty_users: true,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert_eq!(state.current_map_params().seed, 111);
    let remaining_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(remaining_users, 1);

    // 確認画面を開いた後に他の管理者が再生成済みなら、同じシーズンIDでも新盤面を変更しない。
    let mut events = state.broadcast_tx.subscribe();
    let before_phase = state.current_phase_override();
    for phase in ["active", "frozen"] {
        let missing = admin_set_phase(
            ConnectInfo(addr), State(state.clone()), headers.clone(),
            Json(DevPhasePayload { phase: phase.into(), entity_generation: None }),
        ).await;
        assert_eq!(missing.status(), StatusCode::CONFLICT);
        assert_eq!(state.current_phase_override(), before_phase);
    }
    let (phase_status, phase_body) = parse(admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload { phase: "frozen".into(), entity_generation: Some(first_generation) }),
    ).await).await;
    assert_eq!(phase_status, StatusCode::CONFLICT);
    assert_eq!(phase_body["code"], "entity_generation_mismatch");
    assert_eq!(state.current_phase_override(), before_phase);
    assert_eq!(crate::db::load_setting(&state.pool, "phase_override").await, None);
    let stale_reset = serde_json::from_value(serde_json::json!({
        "width": 250, "height": 250, "land_ratio_pct": 40, "continent_ratio_pct": 80,
        "seed": 222, "require_empty_users": false, "entity_generation": me0_body["entity_generation"],
    })).unwrap();
    let mut missing: AdminRegenerateMapPayload = serde_json::from_value(serde_json::json!({
        "width": 1000, "height": 500, "land_ratio_pct": 50, "continent_ratio_pct": 50
    })).unwrap();
    missing.require_empty_users = false;
    assert_eq!(admin_regenerate_map(
        ConnectInfo(addr), State(state.clone()), headers.clone(), Json(missing),
    ).await.status(), StatusCode::CONFLICT);
    let (stale_status, stale_body) = parse(admin_regenerate_map(
        ConnectInfo(addr), State(state.clone()), headers.clone(), Json(stale_reset),
    ).await).await;
    assert_eq!(stale_status, StatusCode::CONFLICT);
    assert_eq!(stale_body["code"], "entity_generation_mismatch");
    assert!(events.try_recv().is_err());
    assert_eq!(state.current_map_params().seed, 111);
    assert_eq!(crate::db::load_map_meta(&state.pool, 1).await.unwrap().unwrap().seed, 111);
    assert_eq!(state.current_entity_generation().await.unwrap(), me1_body["entity_generation"]);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool).await.unwrap(), 1);

    let (phase_status, _) = parse(admin_set_phase(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(DevPhasePayload {
            phase: "frozen".into(),
            entity_generation: Some(me1_body["entity_generation"].as_str().unwrap().to_owned()),
        }),
    ).await).await;
    assert_eq!(phase_status, StatusCode::OK);
    assert_eq!(state.current_phase_override(), Some(SeasonPhase::Frozen));

    // 5. require_empty_users = false ならユーザーが存在しても従来通り再生成成功しユーザーがリセットされる
    let (force_status, force_body) = parse(
        admin_regenerate_map(
            ConnectInfo(addr),
            State(state.clone()),
            headers,
            Json(AdminRegenerateMapPayload {
                entity_generation: Some(state.current_entity_generation().await.unwrap()),
                width: 250, height: 250,
                land_ratio_pct: 40,
                continent_ratio_pct: 80,
                max_island_count: None,
                max_lake_count: None,
                max_lake_area_pct: 5,
                seed: Some(333),
                require_empty_users: false,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(force_status, StatusCode::OK);
    assert_eq!(force_body["ok"], true);
    assert_eq!(state.current_map_params().seed, 333);
    let after_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(after_users, 0);
}

#[tokio::test]
async fn retention_requires_the_exact_confirmed_seasons_after_rollover() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 5));
    state.cache_admin_session("retention".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut rules = state.current_game_rules();
    rules.timelapse_retention = 1;
    for sid in 1..=4 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?,1,0,1,5,8,1)")
            .bind(sid).execute(&state.pool).await.unwrap();
    }
    for (ids, status) in [(None, StatusCode::CONFLICT), (Some(""), StatusCode::CONFLICT), (Some("  "), StatusCode::CONFLICT), (Some("1,,2"), StatusCode::BAD_REQUEST), (Some("2,1"), StatusCode::CONFLICT), (Some("3,2,2,1"), StatusCode::CONFLICT), (Some("1, 3,2"), StatusCode::OK)] {
        let mut headers = HeaderMap::new();
        headers.insert("x-admin-token", HeaderValue::from_static("retention"));
        if let Some(ids) = ids {
            headers.insert("x-confirmed-timelapse-ids", HeaderValue::from_static(ids));
        }
        let resp = admin_update_rules_config(
            ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), headers, Json(rules),
        ).await;
        assert_eq!(resp.status(), status);
        let retained: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_archives WHERE retained=1")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(retained, if status.is_success() { 1 } else { 4 });
        assert_eq!(state.current_game_rules().timelapse_retention, u32::from(status.is_success()));
    }
}

#[tokio::test]
async fn retention_update_from_another_tab_is_not_reverted_and_survives_next_rollover() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 5));
    state.cache_admin_session("retention_2tab".into(), "admin".into(), Utc::now().timestamp() + 3600).await;

    // 初期状態: 保持上限 3、既存アーカイブは 2 件（直ちに削除される対象がない状態）
    let mut initial_rules = state.current_game_rules();
    initial_rules.timelapse_retention = 3;
    *state.game_rules.write() = initial_rules;
    for sid in 1..=2 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(sid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // タブA: 日程セクションから保持上限を 3 -> 10 に引き上げて保存
    let mut tab_a_rules = initial_rules;
    tab_a_rules.timelapse_retention = 10;
    let mut headers_a = HeaderMap::new();
    headers_a.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_a.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_a = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_a,
        Json(tab_a_rules),
    )
    .await;
    assert_eq!(resp_a.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // タブB (1): 古い取得値 (timelapse_retention = 3) のまま日程以外を保存しても保持上限は 10 のまま維持される
    let mut tab_b_other = initial_rules;
    tab_b_other.max_layers = 8;
    let mut headers_b_other = HeaderMap::new();
    headers_b_other.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_b_other.insert("x-preserve-timelapse-retention", HeaderValue::from_static("1"));
    let resp_b_other = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_b_other,
        Json(tab_b_other),
    )
    .await;
    assert_eq!(resp_b_other.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_layers, 8);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // タブB (2): 古い取得値 (3) のまま日程セクションを保存すると直ちに削除対象がなくても 409 で競合拒否される
    let mut tab_b_schedule = initial_rules;
    tab_b_schedule.season_start_hour = 21;
    let mut headers_b_schedule = HeaderMap::new();
    headers_b_schedule.insert("x-admin-token", HeaderValue::from_static("retention_2tab"));
    headers_b_schedule.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_b_schedule = admin_update_rules_config(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()),
        State(state.clone()),
        headers_b_schedule,
        Json(tab_b_schedule),
    )
    .await;
    assert_eq!(resp_b_schedule.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 次のシーズン切替を 2 回経てアーカイブが 4 件になっても、保持上限 10 が維持されているため古い録画が消えない
    let rules_after = state.current_game_rules();
    for (sid, cycle) in [(3i64, 3i64), (4i64, 4i64)] {
        sqlx::query(
            "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (?, 0, 10, 10, X'1f8b', 0, NULL, '2026-12-16T00:00:00Z')",
        )
        .bind(sid)
        .execute(&state.pool)
        .await
        .unwrap();
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::archive_timelapse_in_tx(&mut tx, sid, cycle, rules_after)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let retained_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT season_id FROM timelapse_archives WHERE retained = 1 ORDER BY season_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(retained_ids, vec![1, 2, 3, 4]);
}

#[tokio::test]
async fn admin_update_game_title_persists_broadcasts_and_validates() {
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

    // 初期値はデフォルト「勢力図」
    let status_resp = season_status(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    let status_bytes = axum::body::to_bytes(status_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_json: serde_json::Value = serde_json::from_slice(&status_bytes).unwrap();
    assert_eq!(status_json["game_title"], "勢力図");

    // 未認証は 401
    let unauth_resp = admin_update_game_title(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AdminUpdateGameTitlePayload {
            game_title: "別タイトル".into(),
            expected_game_title: None,
        }),
    )
    .await;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // 管理者セッションを用意
    let admin_token = "tok_admin_game_title";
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

    // 空文字・文字数超過・制御文字は 400
    for bad in ["   ", &"あ".repeat(33), "改行\n禁止"] {
        let bad_resp = admin_update_game_title(
            ConnectInfo(addr),
            State(state.clone()),
            admin_headers.clone(),
            Json(AdminUpdateGameTitlePayload {
                game_title: bad.into(),
                expected_game_title: None,
            }),
        )
        .await;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 正常更新: DB永続化・AppState・APIレスポンス・WSブロードキャストを確認
    let mut rx = state.broadcast_tx.subscribe();
    let ok_resp = admin_update_game_title(
        ConnectInfo(addr),
        State(state.clone()),
        admin_headers.clone(),
        Json(AdminUpdateGameTitlePayload {
            game_title: "  勢力戦記 2026  ".into(),
            expected_game_title: Some("勢力図".into()),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_bytes = axum::body::to_bytes(ok_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_bytes).unwrap();
    assert_eq!(ok_json["game_title"], "勢力戦記 2026");
    assert_eq!(state.current_game_title(), "勢力戦記 2026");
    assert_eq!(
        crate::db::load_game_title(&state.pool).await.unwrap(),
        "勢力戦記 2026"
    );

    // WS イベント検証（フレーム先頭 1 バイトは opcode）
    let frame = rx.try_recv().expect("WS broadcast expected");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "game_title_updated");
    assert_eq!(ev["game_title"], "勢力戦記 2026");

    // 別画面の変更を巻き戻さず、同じ内容の再送は成功として扱う。
    for (title, expected_status) in [
        ("古い画面から変更", StatusCode::CONFLICT),
        (" 勢力戦記 2026 ", StatusCode::OK),
    ] {
        let resp = admin_update_game_title(
            ConnectInfo(addr),
            State(state.clone()),
            admin_headers.clone(),
            Json(AdminUpdateGameTitlePayload {
                game_title: title.into(),
                expected_game_title: Some("勢力図".into()),
            }),
        )
        .await;
        assert_eq!(resp.status(), expected_status);
        assert_eq!(state.current_game_title(), "勢力戦記 2026");
        assert_eq!(
            crate::db::load_game_title(&state.pool).await.unwrap(),
            "勢力戦記 2026"
        );
        assert!(rx.try_recv().is_err());
    }
    let legacy: AdminUpdateGameTitlePayload =
        serde_json::from_str(r#"{"game_title":"旧形式"}"#).unwrap();
    assert_eq!(legacy.expected_game_title, None);

    // season_status / admin_me にも反映される
    let status_after_resp =
        season_status(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let status_after_bytes = axum::body::to_bytes(status_after_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_after: serde_json::Value = serde_json::from_slice(&status_after_bytes).unwrap();
    assert_eq!(status_after["game_title"], "勢力戦記 2026");
    let admin_after_resp =
        admin_me(ConnectInfo(addr), State(state.clone()), admin_headers).await;
    let admin_after_bytes = axum::body::to_bytes(admin_after_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let admin_after: serde_json::Value = serde_json::from_slice(&admin_after_bytes).unwrap();
    assert_eq!(admin_after["game_title"], "勢力戦記 2026");
}

#[test]
fn admin_regenerate_map_payload_requires_dimensions() {
    // width + height 指定
    let p1: admin::AdminRegenerateMapPayload = serde_json::from_str(
        r#"{"width":1000,"height":500,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    )
    .expect("width/height payload should deserialize");
    assert_eq!(p1.width, 1000);
    assert_eq!(p1.height, 500);

    assert!(serde_json::from_str::<admin::AdminRegenerateMapPayload>(
        r#"{"size":250,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    ).is_err());

    // width / size 両方欠落時はエラー
    let err = serde_json::from_str::<admin::AdminRegenerateMapPayload>(
        r#"{"height":500,"land_ratio_pct":40,"continent_ratio_pct":80}"#,
    );
    assert!(err.is_err());
}

#[tokio::test]
async fn admin_update_all_config_is_atomic_and_preserves_ap_settings_and_logs_on_rejection() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let uid = insert_test_user(&state.pool, "atomic_user", "tok_atomic").await;
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    state
        .cache_admin_session("adm_all_cfg".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_cfg"));

    let orig_ap = state.current_ap_config();
    let orig_cost = state.current_cost_config();
    let orig_rules = state.current_game_rules();

    // 1) AP上限引き下げ(100 -> 40)を含む一括保存だが、ルールが全周期フレーム上限超過で拒否されるケース
    let mut lower_ap = orig_ap;
    lower_ap.max_ap = 40;
    lower_ap.initial_ap = 40;
    lower_ap.refill_min = 5;
    lower_ap.refill_max = 10;

    let mut changed_cost = orig_cost;
    changed_cost.claim_cost = orig_cost.claim_cost + 1;

    let mut invalid_rules = orig_rules;
    invalid_rules.season_origin_month = 202602;
    invalid_rules.season_months = 16;
    invalid_rules.season_start_day = 1;
    invalid_rules.tick_interval_minutes = 7;

    let rej_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: lower_ap,
            cost_config: changed_cost,
            game_rules: invalid_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(rej_resp.status(), StatusCode::BAD_REQUEST);

    // 拒否時は AP 残高・設定・ログが一切変わっていないこと
    let user_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap, 100);
    assert_eq!(state.current_ap_config(), orig_ap);
    assert_eq!(state.current_cost_config(), orig_cost);
    assert_eq!(state.current_game_rules(), orig_rules);
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(log_cnt, 0);

    // 2) 正常な一括保存は AP 切り詰め・設定・ログを 1 回でまとめて確定すること
    let mut valid_rules = orig_rules;
    valid_rules.max_ticks = 250;
    let ok_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: lower_ap,
            cost_config: changed_cost,
            game_rules: valid_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);

    let user_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap_after, 40);
    assert_eq!(state.current_ap_config(), lower_ap);
    assert_eq!(state.current_cost_config(), changed_cost);
    assert_eq!(state.current_game_rules().max_ticks, 250);
    let log_cnt_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(log_cnt_after >= 3);
}

#[tokio::test]
async fn admin_update_rules_config_patch_preserves_unrelated_fields_and_detects_conflicts() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_patch_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_patch_tok"));

    let orig = state.current_game_rules();

    // 1) 別タブが日程と領土ルールを変更して保存
    let updated_max_layers = if orig.max_layers == 10 { 12 } else { 10 };
    let mut tab_b_rules = orig;
    tab_b_rules.season_start_day = 20;
    tab_b_rules.max_layers = updated_max_layers;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(tab_b_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2) タブAが外交設定（停戦期間）だけの差分パッチを送信 -> 日程・領土ルールは巻き戻らない
    let mut changes = serde_json::Map::new();
    changes.insert("ceasefire_duration_ticks".into(), serde_json::json!(15));
    let mut base = serde_json::Map::new();
    base.insert(
        "ceasefire_duration_ticks".into(),
        serde_json::json!(orig.ceasefire_duration_ticks),
    );
    let patch_resp = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload { changes, base })),
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let after_diplomacy = state.current_game_rules();
    assert_eq!(after_diplomacy.ceasefire_duration_ticks, 15);
    assert_eq!(after_diplomacy.season_start_day, 20, "別タブで保存した日程が維持されるべきです");
    assert_eq!(after_diplomacy.max_layers, updated_max_layers, "別タブで保存した領土ルールが維持されるべきです");

    // 3) 同じ項目 (max_layers) を旧値ベースで変更しようとすると 409 Conflict で競合検知されること
    let mut conflict_changes = serde_json::Map::new();
    conflict_changes.insert("max_layers".into(), serde_json::json!(8));
    let mut conflict_base = serde_json::Map::new();
    conflict_base.insert("max_layers".into(), serde_json::json!(orig.max_layers));
    let conflict_resp = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: conflict_changes,
            base: conflict_base,
        })),
    )
    .await;
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let conflict_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(conflict_json["code"], "config_conflict");
    assert_eq!(state.current_game_rules().max_layers, updated_max_layers);
}

#[tokio::test]
async fn admin_update_all_config_persists_max_ticks_auto_across_restart_and_next_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_all_auto".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_auto"));

    let cur_cycle = state.current_cycle_id();
    let next_cycle = cur_cycle + 1;
    let cur_cal_max = state.current_schedule().max_ticks(cur_cycle);

    // 1) 暦追従 -> 固定 (一括保存)
    let mut fixed_rules = state.current_game_rules();
    fixed_rules.max_ticks = 300;
    let resp1 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: fixed_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, 300);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded1 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded1.max_ticks, 300);
    assert_eq!(reloaded1.max_ticks_auto, Some(false));
    assert!(!reloaded1.is_max_ticks_auto_for_cycle(next_cycle));

    // 2) 固定 -> 標準 (一括保存で現行サイクルの暦上限へ戻す -> max_ticks_auto = Some(true))
    let mut std_rules = state.current_game_rules();
    std_rules.max_ticks = cur_cal_max;
    let resp2 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: std_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded2 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded2.max_ticks_auto, Some(true));
    assert!(reloaded2.is_max_ticks_auto_for_cycle(next_cycle));

    // 3) 固定値が暦上限と一致する場合: 間隔変更で暦上限が変わった後に、変更前の暦上限を明示固定で一括保存しても
    //    固定のまま維持され、再起動後・次シーズン切替後も暦追従へ化けない
    let mut explicit_headers = adm_headers.clone();
    explicit_headers.insert("x-explicit-max-ticks", HeaderValue::from_static("1"));
    let mut fixed_at_cal = state.current_game_rules();
    fixed_at_cal.tick_interval_minutes = 60;
    // 変更前と同じ max_ticks (cur_cal_max) を明示固定で一括保存
    let resp3 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        explicit_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: fixed_at_cal,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded3 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded3.max_ticks, cur_cal_max);
    assert_eq!(reloaded3.max_ticks_auto, Some(false));

    // 固定値が新暦上限と一致する状態を作ってから、日程だけ一括保存しても固定(false)が維持される
    let cur_cal_after = state.current_schedule().max_ticks(cur_cycle);
    {
        let mut g = state.game_rules.write();
        g.max_ticks = cur_cal_after;
        g.max_ticks_auto = Some(false);
    }
    let mut sched_only = state.current_game_rules();
    sched_only.tick_interval_minutes = 30;
    let resp4 = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: sched_only,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_after);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));
    let reloaded4 = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded4.max_ticks, cur_cal_after);
    assert_eq!(reloaded4.max_ticks_auto, Some(false));
    assert!(!reloaded4.is_max_ticks_auto_for_cycle(next_cycle));
}

#[tokio::test]
async fn admin_reset_max_ticks_auto_switches_same_fixed_value_to_calendar_follow_on_single_and_all_save() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let cur_cycle = state.current_cycle_id();
    let cur_cal_max = state.current_schedule().max_ticks(cur_cycle);
    // 28/29/30/31日の差で暦上限が変わる次サイクルを選ぶ
    let next_cycle = (cur_cycle + 1..=cur_cycle + 12)
        .find(|&cid| state.current_schedule().max_ticks(cid) != cur_cal_max)
        .expect("暦上限が異なる次期が存在する");
    let next_cal_max = state.current_schedule().max_ticks(next_cycle);

    {
        let mut g = state.game_rules.write();
        g.max_ticks = cur_cal_max;
        g.max_ticks_auto = Some(false);
    }

    state
        .cache_admin_session(
            "adm_reset_auto_tok".to_string(),
            "admin".to_string(),
            Utc::now().timestamp() + 3600,
        )
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_reset_auto_tok"));
    let addr: SocketAddr = "127.0.0.1:12352".parse().unwrap();

    // 1) 無関係な保存（reset ヘッダーなし）だけでは今期の標準値と同じ固定値は固定(false)のまま
    let mut same_explicit_headers = adm_headers.clone();
    same_explicit_headers.insert("x-explicit-max-ticks", HeaderValue::from_static("1"));
    let resp_keep_fixed = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        same_explicit_headers,
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: serde_json::Map::new(),
        })),
    )
    .await;
    assert_eq!(resp_keep_fixed.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(false));

    // 2) 単独保存で reset ヘッダーあり: 今期の標準値と同じ固定値でも暦追従(true)へ切り替わり永続化される
    let mut reset_headers = adm_headers.clone();
    reset_headers.insert("x-reset-max-ticks-auto", HeaderValue::from_static("1"));
    let reset_base = serde_json::json!({"max_ticks": cur_cal_max, "max_ticks_auto": false})
        .as_object().unwrap().clone();
    state.game_rules.write().max_ticks = cur_cal_max + 1;
    let resp_single = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: reset_base.clone(),
        })),
    )
    .await;
    let resp_all = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: reset_base.clone(),
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp_single.status(), StatusCode::CONFLICT);
    assert_eq!(resp_all.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max + 1);
    state.game_rules.write().max_ticks = cur_cal_max;
    let resp_single = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: reset_base.clone(),
        })),
    )
    .await;
    assert_eq!(resp_single.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded_single = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded_single.max_ticks_auto, Some(true));
    assert_eq!(reloaded_single.for_cycle(cur_cycle, next_cycle).max_ticks, next_cal_max);

    let resp_single = admin_update_rules_config_route(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(RulesPatchPayload {
            changes: serde_json::Map::new(),
            base: reset_base.clone(),
        })),
    )
    .await;
    assert_eq!(resp_single.status(), StatusCode::OK);

    // 同じ数値のまま固定し、再読込後も日数が異なる月に追従しない。
    let fixed_patch = RulesPatchPayload {
        changes: serde_json::json!({"max_ticks_auto": false}).as_object().unwrap().clone(),
        base: serde_json::json!({"max_ticks": cur_cal_max, "max_ticks_auto": true}).as_object().unwrap().clone(),
    };
    let fixed = admin_update_rules_config_route(
        ConnectInfo(addr), State(state.clone()), adm_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(fixed_patch.clone())),
    ).await;
    assert_eq!(fixed.status(), StatusCode::OK);
    let persisted = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(persisted.max_ticks_auto, Some(false));
    assert_eq!(persisted.for_cycle(cur_cycle, next_cycle).max_ticks, cur_cal_max);

    // 別タブは固定への変更を知らず、異なる数値で保存しようとする。
    let mut stale = fixed_patch.clone();
    stale.changes.insert("max_ticks".into(), serde_json::json!(cur_cal_max + 1));
    let conflict = admin_update_rules_config_route(
        ConnectInfo(addr), State(state.clone()), adm_headers.clone(),
        Json(AdminRulesConfigRequest::Patch(stale)),
    ).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);

    // 3) 一括保存で標準へ戻す
    let resp_all = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        reset_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: reset_base.clone(),
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp_all.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().max_ticks, cur_cal_max);
    assert_eq!(state.current_game_rules().max_ticks_auto, Some(true));
    let reloaded_all = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(reloaded_all.max_ticks_auto, Some(true));
    assert_eq!(reloaded_all.for_cycle(cur_cycle, next_cycle).max_ticks, next_cal_max);
    let fixed = admin_update_all_config(
        ConnectInfo(addr), State(state.clone()), adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: state.current_ap_config(),
            cost_config: state.current_cost_config(),
            game_rules: state.current_game_rules(),
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: Some(fixed_patch),
            point_unit: None,
            expected_point_unit: None,
        }),
    ).await;
    assert_eq!(fixed.status(), StatusCode::OK);
    let persisted = crate::db::load_game_rules(&state.pool).await.unwrap();
    assert_eq!(persisted.max_ticks_auto, Some(false));
    assert_eq!(persisted.for_cycle(cur_cycle, next_cycle).max_ticks, cur_cal_max);
}

#[tokio::test]
async fn admin_individual_config_patches_merge_at_save_and_reject_conflicts() {
    let (state, headers, addr) = setup_phase_admin().await;
    let uid = insert_test_user(&state.pool, "config_user", "config_user_session").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(uid).execute(&state.pool).await.unwrap();
    state.ap_config.write().max_ap = 200;
    state.cost_config.write().claim_cost = 2;

    // 古い画面で別項目だけを変更した。ブラウザは 2.0 や 1.0 を整数として送る。
    let mut ap = serde_json::to_value(state.current_ap_config()).unwrap();
    ap["max_ap"] = 100.into();
    ap["endgame_ap_multiplier"] = 3.into();
    ap["patch"] = serde_json::json!({
        "base": {"endgame_ap_multiplier": 2}, "changes": {"endgame_ap_multiplier": 3}
    });
    let mut cost = serde_json::to_value(state.current_cost_config()).unwrap();
    cost["claim_cost"] = 1.into();
    cost["core_distance_rate"] = 0.into();
    cost["patch"] = serde_json::json!({
        "base": {"core_distance_rate": 1}, "changes": {"core_distance_rate": 0}
    });
    let save_ap = |body| admin_update_ap_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    let save_cost = |body| admin_update_cost_config(
        ConnectInfo(addr), State(state.clone()), headers.clone(),
        Json(serde_json::from_value(body).unwrap()),
    );
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::OK);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::OK);
    let saved_ap = state.current_ap_config();
    let saved_cost = state.current_cost_config();
    assert_eq!(saved_ap.max_ap, 200);
    assert_eq!(saved_ap.endgame_ap_multiplier, 3.0);
    assert_eq!(saved_cost.claim_cost, 2);
    assert_eq!(saved_cost.core_distance_rate, 0.0);
    let balance: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid).fetch_one(&state.pool).await.unwrap();
    assert_eq!(balance, 180);

    // 同じ値への再送は成功し、別の値への変更は編集元が古ければ拒否する。
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::OK);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::OK);
    ap["patch"]["changes"]["endgame_ap_multiplier"] = 4.into();
    cost["patch"]["changes"]["core_distance_rate"] = 2.into();
    assert_eq!(save_ap(ap.clone()).await.status(), StatusCode::CONFLICT);
    assert_eq!(save_cost(cost.clone()).await.status(), StatusCode::CONFLICT);
    ap["patch"] = serde_json::json!({"base": {}, "changes": {"max_ap": 100}});
    cost["patch"] = serde_json::json!({"base": {"claim_cost": 2}, "changes": {"claim_cost": 0}});
    assert_eq!(save_ap(ap).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(save_cost(cost).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.current_ap_config(), saved_ap);
    assert_eq!(state.current_cost_config(), saved_cost);
    assert_eq!(crate::db::load_ap_config(&state.pool).await.unwrap(), saved_ap);
    assert_eq!(crate::db::load_cost_config(&state.pool).await.unwrap(), saved_cost);

    // 差分を付けない旧形式では従来どおり全項目を反映する。
    let mut full_ap = serde_json::to_value(saved_ap).unwrap();
    full_ap["refill_min"] = 0.into();
    let mut full_cost = serde_json::to_value(saved_cost).unwrap();
    full_cost["claim_cost"] = 3.into();
    assert_eq!(save_ap(full_ap).await.status(), StatusCode::OK);
    assert_eq!(save_cost(full_cost).await.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().refill_min, 0);
    assert_eq!(state.current_cost_config().claim_cost, 3);
}

#[tokio::test]
async fn admin_update_all_config_preserves_unmodified_ap_and_cost_and_rejects_same_field_conflict() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state
        .cache_admin_session("adm_all_patch".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_all_patch"));

    let stale_ap = state.current_ap_config();
    let stale_cost = state.current_cost_config();
    let stale_rules = state.current_game_rules();

    // 1) 別タブが AP 上限を 200 へ引き上げ、ユーザーが 180 AP を保有している状態にする
    let mut latest_ap = stale_ap;
    latest_ap.max_ap = 200;
    *state.ap_config.write() = latest_ap;
    let uid = insert_test_user(&state.pool, "rich_ap_user", "rich_tok").await;
    sqlx::query("UPDATE users SET ap = 180 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 2) 古い画面から無関係なルール項目 (ceasefire_duration_ticks) だけを一括保存 -> 最新 AP 上限 200 と残高 180 が維持される
    let mut rule_changes = serde_json::Map::new();
    rule_changes.insert("ceasefire_duration_ticks".into(), serde_json::json!(12));
    let mut rule_base = serde_json::Map::new();
    rule_base.insert(
        "ceasefire_duration_ticks".into(),
        serde_json::json!(stale_rules.ceasefire_duration_ticks),
    );
    let ok_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminUpdateAllConfigPayload {
            ap_config: stale_ap,
            cost_config: stale_cost,
            game_rules: stale_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: serde_json::Map::new(),
                base: serde_json::Map::new(),
            }),
            game_rules_patch: Some(RulesPatchPayload {
                changes: rule_changes,
                base: rule_base,
            }),
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_ap_config().max_ap, 200, "最新の AP 上限が維持されるべきです");
    let user_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(user_ap_after, 180, "ユーザーの AP 残高が旧上限でクランプされてはいけません");
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 12);

    // 3) 同一項目 (max_ap) を旧値ベースで変更しようとすると 409 Conflict で拒否され、他項目も一切変更されない
    let mut ap_conflict_changes = serde_json::Map::new();
    ap_conflict_changes.insert("max_ap".into(), serde_json::json!(150));
    let mut ap_conflict_base = serde_json::Map::new();
    ap_conflict_base.insert("max_ap".into(), serde_json::json!(stale_ap.max_ap));
    let mut cost_changes = serde_json::Map::new();
    cost_changes.insert("claim_cost".into(), serde_json::json!(stale_cost.claim_cost + 1));
    let mut cost_base = serde_json::Map::new();
    cost_base.insert("claim_cost".into(), serde_json::json!(stale_cost.claim_cost));
    let conflict_resp = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminUpdateAllConfigPayload {
            ap_config: stale_ap,
            cost_config: stale_cost,
            game_rules: stale_rules,
            ap_config_patch: Some(RulesPatchPayload {
                changes: ap_conflict_changes,
                base: ap_conflict_base,
            }),
            cost_config_patch: Some(RulesPatchPayload {
                changes: cost_changes,
                base: cost_base,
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
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(conflict_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "config_conflict");
    assert_eq!(state.current_ap_config().max_ap, 200);
    assert_eq!(state.current_cost_config().claim_cost, stale_cost.claim_cost);
}

#[tokio::test]
async fn admin_update_all_config_protects_timelapse_retention_against_stale_full_save_through_next_archive() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        5,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let exp = Utc::now().timestamp() + 3600;
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
        .bind(hash_session_token("all_retention_tok"))
        .bind(crate::db::now_rfc3339())
        .bind(exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state
        .cache_admin_session("all_retention_tok".into(), "admin".into(), exp)
        .await;

    // 初期状態: 保持上限 3、既存アーカイブ 2 件（即時の削除対象は 0 件）
    let mut stale_rules = state.current_game_rules();
    stale_rules.timelapse_retention = 3;
    *state.game_rules.write() = stale_rules;
    for sid in 1..=2 {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(sid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 別タブで保持上限を 3 -> 10 に引き上げ
    let mut updated_rules = stale_rules;
    updated_rules.timelapse_retention = 10;
    let mut hdr_a = HeaderMap::new();
    hdr_a.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_a.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_a = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_a,
        Json(updated_rules),
    )
    .await;
    assert_eq!(resp_a.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    let ap_cfg = state.current_ap_config();
    let cost_cfg = state.current_cost_config();

    // 1) 全量保存 (game_rules_patch=None) でヘッダ照合なしに旧値 3 を送ると 409 で拒否され、10 が維持される
    let mut stale_full_rules = stale_rules;
    stale_full_rules.ceasefire_duration_ticks = 9;
    let mut hdr_no_guard = HeaderMap::new();
    hdr_no_guard.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    let resp_no_guard = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_no_guard,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp_no_guard.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 2) 全量保存で古い X-Expected-Timelapse-Retention: 3 を付けても 409 で拒否され、10 が維持される
    let mut hdr_stale_expected = HeaderMap::new();
    hdr_stale_expected.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_stale_expected.insert("x-expected-timelapse-retention", HeaderValue::from_static("3"));
    let resp_stale_expected = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_stale_expected,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp_stale_expected.status(), StatusCode::CONFLICT);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 3) X-Preserve-Timelapse-Retention: 1 付きなら全量保存でも他項目を反映しつつ保持上限 10 を維持する
    let mut hdr_preserve = HeaderMap::new();
    hdr_preserve.insert("x-admin-token", HeaderValue::from_static("all_retention_tok"));
    hdr_preserve.insert("x-preserve-timelapse-retention", HeaderValue::from_static("1"));
    let resp_preserve = admin_update_all_config(
        ConnectInfo(addr),
        State(state.clone()),
        hdr_preserve,
        Json(AdminUpdateAllConfigPayload {
            ap_config: ap_cfg,
            cost_config: cost_cfg,
            game_rules: stale_full_rules,
            ap_config_patch: None,
            cost_config_patch: None,
            game_rules_patch: None,
            point_unit: None,
            expected_point_unit: None,
        }),
    )
    .await;
    assert_eq!(resp_preserve.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 9);
    assert_eq!(state.current_game_rules().timelapse_retention, 10);

    // 4) 次シーズンのアーカイブ追加（計4件 > 旧上限3）でも、最新上限 10 が維持されているため古いアーカイブが消えない
    let retention = state.current_game_rules().timelapse_retention;
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    for (sid, cycle) in [(3i64, 3i64), (4i64, 4i64)] {
        sqlx::query("INSERT INTO timelapse_archives VALUES (?, ?, 0, 1, 5, 8, 1)")
            .bind(sid)
            .bind(cycle)
            .execute(&mut *tx)
            .await
            .unwrap();
        let expired = crate::db::apply_timelapse_retention(&mut tx, retention)
            .await
            .unwrap();
        assert!(expired.is_empty(), "最新上限 10 のため削除されてはいけません");
    }
    tx.commit().await.unwrap();
    let archive_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_archives")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(archive_count, 4);
}

#[tokio::test]
async fn queued_admin_phase_cannot_change_the_next_board() {
    for phase in ["active", "frozen"] {
        let (state, headers, addr) = setup_phase_admin().await;
        let before = state.current_phase_override();
        let lock = state.action_mutex.lock().await;
        let request = admin_set_phase(ConnectInfo(addr), State(state.clone()), headers,
            Json(DevPhasePayload { phase: phase.into(),
                entity_generation: Some(state.current_entity_generation().await.unwrap()) }));
        tokio::pin!(request);
        tokio::select! {
            _ = state.wait_for_admin_lock_waits(1) => {},
            _ = &mut request => panic!("排他取得前に応答"),
        }
        state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        drop(lock);
        assert_eq!(request.await.status(), StatusCode::CONFLICT);
        assert_eq!(state.current_phase_override(), before);
    }
}

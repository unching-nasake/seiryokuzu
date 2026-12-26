use super::*;

#[tokio::test]
async fn list_factions_cache_hits_and_invalidates_on_create() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cache_u1', 'h', 30, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)")
        .bind(hash_session_token("tok_cache_1"))
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_user_session("tok_cache_1".to_string(), 1, Utc::now().timestamp() + 3600);

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 初回呼び出しでキャッシュが構築される（0件）
    let resp1 = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = axum::body::to_bytes(resp1.into_body(), usize::MAX)
        .await
        .unwrap();
    let list1: Vec<serde_json::Value> = serde_json::from_slice(&body1).unwrap();
    assert!(list1.is_empty());
    assert!(state.factions_cache.read().is_some());

    // 勢力作成するとキャッシュが無効化され、次回の list_factions で新勢力が返る
    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cache_1"),
        Json(CreateFactionPayload { name: "CacheTest".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    assert!(state.factions_cache.read().is_none());

    // 通常操作中でも、経済一覧の更新ロックやキャッシュに依存しない。
    {
        let _action = state.action_mutex.lock().await;
        let _refresh = state.factions_refresh_lock.lock().await;
        let display = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            list_faction_display(ConnectInfo(addr), State(state.clone()), HeaderMap::new()),
        ).await.unwrap();
        assert_eq!(display.status(), StatusCode::OK);
        assert_eq!(display.headers()["x-board-generation"],
            format!("1:{}", state.map_generation.load(std::sync::atomic::Ordering::Acquire)));
        let body = axum::body::to_bytes(display.into_body(), usize::MAX).await.unwrap();
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].as_object().unwrap().len(), 3);
        assert_eq!(rows[0]["name"], "CacheTest");
        assert_eq!(rows[0]["color_id"], 3);
        assert!(rows[0]["id"].as_i64().unwrap() > 0);
        assert!(state.factions_cache.read().is_none());
    }

    let resp2 = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();
    let list2: Vec<serde_json::Value> = serde_json::from_slice(&body2).unwrap();
    assert_eq!(list2.len(), 1);
    assert_eq!(list2[0]["name"], "CacheTest");
    assert_eq!(list2[0]["is_extinct"], false);
    sqlx::query("UPDATE factions SET is_extinct=1,territory_count=30,core_count=0")
        .execute(&state.pool).await.unwrap();
    state.invalidate_factions_cache();
    let resp = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(rows[0]["is_extinct"], true);
    assert_eq!(rows[0]["territory_count"], 30);
}

#[tokio::test]
async fn list_factions_cache_rejects_stale_store_after_invalidation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let ttl = std::time::Duration::from_secs(FACTIONS_CACHE_TTL_SECS);
    let epoch_before = state.read_factions_cache(1, ttl).unwrap_err();

    // DB 読み取り中に別リクエストで勢力更新とキャッシュ無効化が走った想定
    state.invalidate_factions_cache();

    // 先行していた古い読み取り結果はキャッシュへ格納されない
    let map = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let stale_stored = state.store_factions_cache_if_fresh(
        1, map,
        epoch_before,
        Bytes::from_static(b"[{\"id\":999}]"),
    );
    assert!(!stale_stored);
    assert!(state.factions_cache.read().is_none());

    // 最新世代で取得した結果は正常に格納される
    let epoch_after = state.read_factions_cache(1, ttl).unwrap_err();
    let fresh_stored =
        state.store_factions_cache_if_fresh(1, map, epoch_after, Bytes::from_static(b"[]"));
    assert!(fresh_stored);
    assert!(state.factions_cache.read().is_some());
}

#[tokio::test]
async fn create_faction_forbidden_during_preparation_phase() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Preparation);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'prep_u1', 'h', 30, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES ('tok_prep_1', 1, ?, unixepoch() + 3600)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_user_session("tok_prep_1".to_string(), 1, Utc::now().timestamp() + 3600);

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_prep_1"),
        Json(CreateFactionPayload { name: "PrepBlocked".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn faction_settings_and_created_and_admin_ap_notifications() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "leader_s", "tok_leader_s").await;
    let member = insert_test_user(&state.pool, "member_s", "tok_member_s").await;
    let outsider = insert_test_user(&state.pool, "outsider_s", "tok_outsider_s").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(16);
    let (tx_o, mut rx_o) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_leader_s".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_member_s".to_string(), tx_m);
    state.register_ws_user_sender(outsider, "tok_outsider_s".to_string(), tx_o);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) create_faction の faction_created に leader_user_id が含まれること
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_s"),
            Json(CreateFactionPayload { name: "設定検証国".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let f_cr = bcast_rx.try_recv().unwrap();
    let ev_cr: serde_json::Value = serde_json::from_slice(&f_cr[1..]).unwrap();
    assert_eq!(ev_cr["type"], "faction_created");
    assert_eq!(ev_cr["name"], "設定検証国");
    assert_eq!(ev_cr["leader_user_id"], leader);

    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '設定検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_member_s"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 勢力設立時の ap_synced と参加通知を消化
    while rx_l.try_recv().is_ok() {}

    // 2) update_faction_settings で変更あり -> member のみに faction_settings_updated が届く
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_s"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: Some(7),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_set = rx_m.try_recv().expect("設定変更時に他メンバーへ通知が届くべきです");
    let ev_set: serde_json::Value = serde_json::from_slice(&f_set[1..]).unwrap();
    assert_eq!(ev_set["type"], "faction_settings_updated");
    assert_eq!(ev_set["faction_id"], fid);
    assert_eq!(ev_set["faction_name"], "設定検証国");
    assert_eq!(ev_set["allow_auto_paint_changed"], true);
    assert_eq!(ev_set["allow_auto_paint"], false);
    assert_eq!(ev_set["join_policy_changed"], true);
    assert_eq!(ev_set["join_policy"], 1);
    assert_eq!(ev_set["color_changed"], true);
    assert_eq!(ev_set["color_id"], 7);
    assert_eq!(ev_set["actor_user_id"], leader);
    assert!(rx_l.try_recv().is_err(), "操作者には送らない");
    assert!(rx_o.try_recv().is_err(), "部外者には送らない");

    // 変更なしの更新では通知されない
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_s"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: Some(7),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(rx_m.try_recv().is_err(), "変更なしの場合は通知されない");

    // 3) admin_grant_ap（個別＆全体）で ap_granted イベントが送信されること
    state.cache_admin_session(
        "adm_ap_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ap_tok"));

    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(member),
                amount: 15,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_ap1 = rx_m.try_recv().expect("個別AP付与通知が届くべきです");
    let ev_ap1: serde_json::Value = serde_json::from_slice(&f_ap1[1..]).unwrap();
    assert_eq!(ev_ap1["type"], "ap_granted");
    assert_eq!(ev_ap1["mode"], "add");
    assert_eq!(ev_ap1["delta"], 15);

    while bcast_rx.try_recv().is_ok() {}
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: None,
                amount: 50,
                mode: Some("set".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let mut found_all_ap = false;
    while let Ok(f) = bcast_rx.try_recv() {
        if f.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&f[1..]) {
                if ev["type"] == "ap_granted" {
                    assert_eq!(ev["all"], true);
                    assert_eq!(ev["mode"], "set");
                    assert_eq!(ev["ap"], 50);
                    found_all_ap = true;
                }
            }
        }
    }
    assert!(found_all_ap, "全体AP設定時に ap_granted がブロードキャストされるべきです");
}

#[tokio::test]
async fn rules_config_ending_boost_updates_state_and_seed_factions_uses_max_ap() {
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
        "adm_rules_clamp".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_rules_clamp"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 終盤ブースト中でも admin_debug_seed_factions の初期 AP 上限は通常の max_ap=100 のまま
    let seed_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(1),
            members_per_faction: Some(1),
            initial_ap: Some(180),
            place_initial_core: Some(false),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(seed_resp.status(), StatusCode::OK);
    let ap_seeded: i64 = sqlx::query_scalar("SELECT MAX(ap) FROM users")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_seeded, 100);

    // rules_config 変更でブースト解除すると endgame_boost_active が false に更新されイベントに実効上限が含まれる
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let mut next_rules = state.current_game_rules();
    next_rules.max_ticks = 100;
    let resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(next_rules),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));

    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "rules_config_updated");
    assert_eq!(ev["effective_max_ap"], 100);
    assert_eq!(ev["endgame_boost"], false);
    assert_eq!(
        ev["summary"],
        "ルール変更（最大 10T → 100T）"
    );
}

#[tokio::test]
async fn leave_empty_no_territory_faction_dissolves_and_enforces_create_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u1 = insert_test_user(&state.pool, "empty_u1", "tok_emp_u1").await;
    let _u2 = insert_test_user(&state.pool, "empty_u2", "tok_emp_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_emp_u1"),
        Json(CreateFactionPayload { name: "空勢力テスト".into(), color_id: 12, x: Some(99), y: Some(12), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '空勢力テスト'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 無領土解散フォールバック検証のため、初期1マス分の領土・履歴をクリアする
    sqlx::query(
        "UPDATE factions SET territory_count = 0, core_count = 0, initial_core_used = 0, ever_had_territory = 0 WHERE id = ?",
    )
    .bind(fid)
    .execute(&state.pool)
    .await
    .unwrap();
    state.board.write().clear_faction_cells_in_place(fid as u16);

    // 勢力主の直接脱退は禁止（400）
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_emp_u1"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let dissolve_resp = dissolve_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_emp_u1"),
        Path(fid),
    )
    .await;
    assert_eq!(dissolve_resp.status(), StatusCode::OK);

    // 解散により即時削除され、同一色枠・勢力名が解放される
    let left_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(left_cnt, 0, "無領土・無人の空勢力は即時削除されるべきです");

    let frame = bcast_rx.try_recv().expect("faction_deleted 通知が届くべきです");
    assert_eq!(frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "faction_deleted");
    assert_eq!(ev["faction_id"], fid);

    // 同一ユーザーがクールダウン内に再設立しようとすると 429 で拒否される
    let cooldown_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_emp_u1"),
        Json(CreateFactionPayload { name: "連打勢力".into(), color_id: 13, x: Some(99), y: Some(13), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(cooldown_resp.status(), StatusCode::TOO_MANY_REQUESTS);

    // 別ユーザーは解放された color_id=12 と同じ名前を再利用できる
    let recreate_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_emp_u2"),
        Json(CreateFactionPayload { name: "空勢力テスト".into(), color_id: 12, x: Some(99), y: Some(12), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(recreate_resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn faction_deleted_event_distinguishes_dissolved_and_admin_deleted() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.cache_admin_session(
        "adm_del_reason_tok".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;

    let _u1 = insert_test_user(&state.pool, "del_u1", "tok_del_u1").await;
    let _u2 = insert_test_user(&state.pool, "del_u2", "tok_del_u2").await;
    let addr1: SocketAddr = "10.30.0.1:12345".parse().unwrap();
    let addr2: SocketAddr = "10.30.0.2:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr1),
            State(state.clone()),
            auth_headers("tok_del_u1"),
            Json(CreateFactionPayload { name: "自主解散国".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '自主解散国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_del_u2"),
            Json(CreateFactionPayload { name: "管理削除国".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '管理削除国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 勢力主による自主解散 -> reason: "dissolved"
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr1),
            State(state.clone()),
            auth_headers("tok_del_u1"),
            Path(fid1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f1 = bcast_rx.try_recv().unwrap();
    let ev1: serde_json::Value = serde_json::from_slice(&f1[1..]).unwrap();
    assert_eq!(ev1["type"], "faction_deleted");
    assert_eq!(ev1["faction_id"], fid1);
    assert_eq!(ev1["reason"], "dissolved");
    assert_eq!(ev1["actor_user_id"], _u1);

    // 2) 管理者削除 -> reason: "admin_deleted"
    let del_payload = delete_faction_payload(&state, fid2).await;
    assert_eq!(
        admin_delete_faction(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("adm_del_reason_tok"),
            Path(fid2),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f2 = bcast_rx.try_recv().unwrap();
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["type"], "faction_deleted");
    assert_eq!(ev2["faction_id"], fid2);
    assert_eq!(ev2["reason"], "admin_deleted");
}

#[tokio::test]
async fn web_push_subscription_lifecycle_validates_transfers_caps_and_unsubscribes() {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use p256::elliptic_curve::sec1::ToEncodedPoint;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.init_vapid_keys().await.unwrap();

    let u1 = insert_test_user(&state.pool, "push_u1", "tok_push_u1").await;
    let u2 = insert_test_user(&state.pool, "push_u2", "tok_push_u2").await;
    let addr_for = |idx: u8| -> SocketAddr {
        format!("10.40.0.{}:12345", idx).parse().unwrap()
    };

    // 1) GET /api/push/vapid-public-key は公開鍵を返す
    let key_resp = get_push_vapid_public_key(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(key_resp.status(), StatusCode::OK);
    let key_body = axum::body::to_bytes(key_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let key_json: serde_json::Value = serde_json::from_slice(&key_body).unwrap();
    assert_eq!(key_json["enabled"], true);
    assert!(key_json["public_key"].as_str().is_some_and(|s| !s.is_empty()));

    let dummy_secret = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
    let p256dh = URL_SAFE_NO_PAD
        .encode(dummy_secret.public_key().to_encoded_point(false).as_bytes());
    let auth = URL_SAFE_NO_PAD.encode([7u8; 16]);

    // 2) 未認証は 401
    let unauth = subscribe_push(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        HeaderMap::new(),
        Json(PushSubscribePayload {
            endpoint: "https://fcm.googleapis.com/fcm/send/sub1".into(),
            p256dh: p256dh.clone(),
            auth: auth.clone(),
        }),
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 3) SSRF 不正エンドポイント / 不正鍵は 400（レートリミット上限回避のため u2 で検証）
    for bad_ep in [
        "http://fcm.googleapis.com/fcm/send/sub1",
        "https://127.0.0.1/push",
        "https://localhost/push",
    ] {
        let bad = subscribe_push(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            logout_headers("tok_push_u2"),
            Json(PushSubscribePayload {
                endpoint: bad_ep.into(),
                p256dh: p256dh.clone(),
                auth: auth.clone(),
            }),
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }
    let bad_key = subscribe_push(
        ConnectInfo(addr_for(4)),
        State(state.clone()),
        logout_headers("tok_push_u2"),
        Json(PushSubscribePayload {
            endpoint: "https://fcm.googleapis.com/fcm/send/sub1".into(),
            p256dh: "invalid_key".into(),
            auth: auth.clone(),
        }),
    )
    .await;
    assert_eq!(bad_key.status(), StatusCode::BAD_REQUEST);

    // 4) 1ユーザー最大5件制限（6件目登録で最古が削除され5件維持）
    for i in 1..=6 {
        let r = subscribe_push(
            ConnectInfo(addr_for(10 + i as u8)),
            State(state.clone()),
            logout_headers("tok_push_u1"),
            Json(PushSubscribePayload {
                endpoint: format!("https://fcm.googleapis.com/fcm/send/ep_{}", i),
                p256dh: p256dh.clone(),
                auth: auth.clone(),
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
    }
    let eps_u1: Vec<String> = sqlx::query_scalar(
        "SELECT endpoint FROM push_subscriptions WHERE user_id = ? ORDER BY id ASC",
    )
    .bind(u1)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(eps_u1.len(), 5);
    assert!(!eps_u1.iter().any(|e| e.ends_with("/ep_1")));
    assert!(eps_u1.iter().any(|e| e.ends_with("/ep_6")));

    // 5) 共有端末で別ユーザー u2 が同一 endpoint ep_6 を購読すると所有者が u2 へ移譲される
    let old_id: i64 = sqlx::query_scalar(
        "SELECT id FROM push_subscriptions WHERE endpoint = 'https://fcm.googleapis.com/fcm/send/ep_6'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let r_transfer = subscribe_push(
        ConnectInfo(addr_for(20)),
        State(state.clone()),
        logout_headers("tok_push_u2"),
        Json(PushSubscribePayload {
            endpoint: "https://fcm.googleapis.com/fcm/send/ep_6".into(),
            p256dh: p256dh.clone(),
            auth: auth.clone(),
        }),
    )
    .await;
    assert_eq!(r_transfer.status(), StatusCode::OK);
    // 移譲前の送信に対する Gone が遅れて届いても、新しい購読は残る。
    crate::push::delete_expired_push_subscription(&state.pool, old_id)
        .await
        .unwrap();
    let owner: i64 = sqlx::query_scalar(
        "SELECT user_id FROM push_subscriptions WHERE endpoint = 'https://fcm.googleapis.com/fcm/send/ep_6'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(owner, u2);

    // 6) unsubscribe は本人の購読のみ解除できる
    assert_eq!(
        unsubscribe_push(
            ConnectInfo(addr_for(21)),
            State(state.clone()),
            logout_headers("tok_push_u1"),
            Json(PushUnsubscribePayload {
                endpoint: "https://fcm.googleapis.com/fcm/send/ep_6".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let still_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM push_subscriptions WHERE endpoint = 'https://fcm.googleapis.com/fcm/send/ep_6'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(still_exists, 1);

    assert_eq!(
        unsubscribe_push(
            ConnectInfo(addr_for(22)),
            State(state.clone()),
            logout_headers("tok_push_u2"),
            Json(PushUnsubscribePayload {
                endpoint: "https://fcm.googleapis.com/fcm/send/ep_6".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let after_unsub: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM push_subscriptions WHERE endpoint = 'https://fcm.googleapis.com/fcm/send/ep_6'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(after_unsub, 0);
}

#[tokio::test]
async fn create_faction_requires_open_land_and_claims_first_cell_without_enclave() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![1u8; 100 * 100];
    // (5, 5) のみ海マスに設定
    terrain[5 * 100 + 5] = 0;
    let mut board = Board::from_terrain(100, 100, &terrain);
    // (6, 6) は既存勢力領土として設定
    let occ_idx = board.idx(6, 6);
    board.cells[occ_idx].faction_id = 99;
    board.cells[occ_idx].color_id = 10;
    board.cells[occ_idx].layers = 1;
    board.mark_chunk_dirty(6, 6);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 2;
    }

    let u_no_coord = insert_test_user(&state.pool, "cf_u1", "tok_cf_u1").await;
    let u_low_ap = insert_test_user(&state.pool, "cf_u2", "tok_cf_u2").await;
    sqlx::query("UPDATE users SET ap = 1 WHERE id = ?")
        .bind(u_low_ap)
        .execute(&state.pool)
        .await
        .unwrap();
    let u_ok = insert_test_user(&state.pool, "cf_u3", "tok_cf_u3").await;
    sqlx::query("UPDATE users SET ap = 2 WHERE id = ?")
        .bind(u_ok)
        .execute(&state.pool)
        .await
        .unwrap();
    let u_no_core = insert_test_user(&state.pool, "cf_u4", "tok_cf_u4").await;

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. 座標未指定は 400
    let r_missing = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u1"),
        Json(CreateFactionPayload {
            name: "座標なし国".into(),
            color_id: 1,
            x: None,
            y: None,
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_missing.status(), StatusCode::BAD_REQUEST);

    // 2. 範囲外は 400
    let r_oob = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u1"),
        Json(CreateFactionPayload {
            name: "範囲外国".into(),
            color_id: 1,
            x: Some(100),
            y: Some(0),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_oob.status(), StatusCode::BAD_REQUEST);

    // 3. 海マスは 400
    let r_sea = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u1"),
        Json(CreateFactionPayload {
            name: "海マス国".into(),
            color_id: 1,
            x: Some(5),
            y: Some(5),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_sea.status(), StatusCode::BAD_REQUEST);

    // 4. 他勢力占領済みマスは 409
    let r_occ = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u1"),
        Json(CreateFactionPayload {
            name: "占領済国".into(),
            color_id: 1,
            x: Some(6),
            y: Some(6),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_occ.status(), StatusCode::CONFLICT);

    // 5. AP不足 (claim_cost=2 に対して AP=1) は 400 かつ勢力未作成・盤面未変更
    let r_ap = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u2"),
        Json(CreateFactionPayload {
            name: "AP不足国".into(),
            color_id: 1,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_ap.status(), StatusCode::BAD_REQUEST);
    assert_eq!(state.board.read().cells[10 * 100 + 10].faction_id, 0);
    let low_ap_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u_low_ap)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(low_ap_fid, 0);
    let _ = u_no_coord;

    // 6. 空き地指定で設立 (claim_cost=2, 保有AP=2 -> 中核距離ペナルティは掛からず成功)
    let mut diff_rx = state.broadcast_diff_tx.subscribe();
    let mut event_rx = state.broadcast_tx.subscribe();
    let r_ok = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u3"),
        Json(CreateFactionPayload {
            name: "初手開拓国".into(),
            color_id: 7,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::CREATED);
    let ok_body = axum::body::to_bytes(r_ok.into_body(), usize::MAX).await.unwrap();
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_body).unwrap();
    let fid = ok_json["id"].as_i64().unwrap();
    assert_eq!(ok_json["x"], 10);
    assert_eq!(ok_json["y"], 10);
    assert_eq!(ok_json["ap"], 0);
    assert_eq!(ok_json["cost"], 2);
    assert_eq!(ok_json["is_core"], true);

    // 盤面と DB 統計が更新されていること
    {
        let b = state.board.read();
        let c = b.cells[b.idx(10, 10)];
        assert_eq!(c.faction_id, fid as u16);
        assert_eq!(c.color_id, 7);
        assert_eq!(c.layers, 1);
        assert!(c.is_core());

        // 設立直後の隣接マスは通常コスト、遠距離マスは飛び地判定になること
        let adj_eval = b
            .evaluate_action_with_all(
                11,
                10,
                fid as u16,
                crate::board::ActionMode::Paint,
                7,
                &state.current_cost_config(),
                &state.current_game_rules(),
            )
            .unwrap();
        assert!(!adj_eval.is_enclave);
        assert_eq!(adj_eval.cost, 2);

        let far_eval = b.evaluate_action_with_all(
            40,
            40,
            fid as u16,
            crate::board::ActionMode::Paint,
            7,
            &state.current_cost_config(),
            &state.current_game_rules(),
        );
        assert_eq!(
            far_eval,
            Err(crate::board::ActionError::NeutralRequiresAdjacencyOrSupply)
        );
        assert_eq!(b.development_at(10, 10), crate::board::MIN_OWNED_DEVELOPMENT);
    }

    let f_row = sqlx::query(
        "SELECT territory_count, core_count, initial_core_used, ever_had_territory FROM factions WHERE id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(f_row.get::<i64, _>("territory_count"), 1);
    assert_eq!(f_row.get::<i64, _>("core_count"), 1);
    assert_eq!(f_row.get::<i64, _>("initial_core_used"), 1);
    assert_eq!(f_row.get::<i64, _>("ever_had_territory"), 1);

    let u_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_ok)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u_ap_after, 0);

    // チャンク永続化を確認
    let cid = state.board.read().chunk_id(10, 10);
    let blob: Vec<u8> = sqlx::query_scalar(
        "SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?",
    )
    .bind(cid as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let mut reloaded = Board::from_terrain(100, 100, &terrain);
    reloaded.load_chunk_bytes(cid, &blob).unwrap();
    assert_eq!(reloaded.cells[reloaded.idx(10, 10)].faction_id, fid as u16);

    // WS 差分と faction_created イベントが配信されていること
    let diff_frame = diff_rx.try_recv().expect("セル差分フレームが配信されるべきです");
    assert_eq!(diff_frame.first(), Some(&crate::protocol::OP_SERVER_CELL_DIFF));
    let ev_frame = event_rx.try_recv().expect("faction_created イベントが配信されるべきです");
    let ev_json: serde_json::Value = serde_json::from_slice(&ev_frame[1..]).unwrap();
    assert_eq!(ev_json["type"], "faction_created");
    assert_eq!(ev_json["x"], 10);
    assert_eq!(ev_json["y"], 10);

    // 7. initial_core_quota == 0 の場合は非中核マスとして塗られる
    state.game_rules.write().initial_core_quota = 0;
    let _ = u_no_core;
    let r_no_core = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u4"),
        Json(CreateFactionPayload {
            name: "非中核設立国".into(),
            color_id: 8,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_no_core.status(), StatusCode::CREATED);
    let nc_body = axum::body::to_bytes(r_no_core.into_body(), usize::MAX).await.unwrap();
    let nc_json: serde_json::Value = serde_json::from_slice(&nc_body).unwrap();
    let nc_fid = nc_json["id"].as_i64().unwrap();
    assert_eq!(nc_json["is_core"], false);
    assert!(!state.board.read().cells[20 * 100 + 20].is_core());
    let nc_row = sqlx::query(
        "SELECT territory_count, core_count, initial_core_used, ever_had_territory FROM factions WHERE id = ?",
    )
    .bind(nc_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(nc_row.get::<i64, _>("territory_count"), 1);
    assert_eq!(nc_row.get::<i64, _>("core_count"), 0);
    assert_eq!(nc_row.get::<i64, _>("initial_core_used"), 0);
    assert_eq!(nc_row.get::<i64, _>("ever_had_territory"), 1);

    // 8. 他勢力の有効な旧中核履歴が残っている空き地での勢力設立は 409 CONFLICT で拒否される
    {
        let mut b = state.board.write();
        let idx_old = b.idx(30, 30);
        b.cells[idx_old].old_core_faction = 99;
        b.cells[idx_old].set_old_core_ttl(4);
        b.mark_chunk_dirty(30, 30);
    }
    let u_old_core = insert_test_user(&state.pool, "cf_u5", "tok_cf_u5").await;
    let _ = u_old_core;
    let r_old_core = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf_u5"),
        Json(CreateFactionPayload {
            name: "旧中核跡国".into(),
            color_id: 9,
            x: Some(30),
            y: Some(30),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r_old_core.status(), StatusCode::CONFLICT);
    assert_eq!(state.board.read().cells[30 * 100 + 30].faction_id, 0);
}

#[tokio::test]
async fn faction_protection_rules_validation_and_creation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // デフォルト保護期間は 20 Tick
    assert_eq!(state.current_game_rules().faction_protection_ticks, 20);

    let mut valid_zero = crate::board::GameRulesConfig::default();
    valid_zero.faction_protection_ticks = 0;
    assert!(valid_zero.validate().is_ok());

    let mut valid_max = crate::board::GameRulesConfig::default();
    valid_max.faction_protection_ticks = 1000;
    assert!(valid_max.validate().is_ok());

    let mut invalid_over = crate::board::GameRulesConfig::default();
    invalid_over.faction_protection_ticks = 1001;
    assert!(invalid_over.validate().is_err());

    state.cache_admin_session(
        "adm_prot_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_prot_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(invalid_over),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let _u1 = insert_test_user(&state.pool, "prot_u1", "tok_prot_1").await;
    let _u2 = insert_test_user(&state.pool, "prot_u2", "tok_prot_2").await;

    // 1. デフォルト 20 Tick で勢力設立 → レスポンス・詳細・一覧・イベント・ログに反映
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let resp1 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_prot_1"),
        Json(CreateFactionPayload {
            name: "保護国A".into(),
            color_id: 1,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::CREATED);
    let bytes1 = axum::body::to_bytes(resp1.into_body(), usize::MAX).await.unwrap();
    let json1: serde_json::Value = serde_json::from_slice(&bytes1).unwrap();
    assert_eq!(json1["protection_remaining_ticks"], 20);
    let fid1 = json1["id"].as_i64().unwrap();

    let mut saw_created_ev = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_created" {
                assert_eq!(ev["protection_remaining_ticks"], 20);
                saw_created_ev = true;
            }
        }
    }
    assert!(saw_created_ev);

    let detail_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_prot_1"),
        Path(fid1),
    )
    .await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_bytes = axum::body::to_bytes(detail_resp.into_body(), usize::MAX).await.unwrap();
    let detail_json: serde_json::Value = serde_json::from_slice(&detail_bytes).unwrap();
    assert_eq!(detail_json["protection_remaining_ticks"], 20);

    let list_resp = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_bytes = axum::body::to_bytes(list_resp.into_body(), usize::MAX).await.unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_bytes).unwrap();
    assert_eq!(list_json[0]["protection_remaining_ticks"], 20);

    // 2. 保護期間 0 に変更して別勢力設立 → 保護なし (0)
    let mut rules_0 = crate::board::GameRulesConfig::default();
    rules_0.faction_protection_ticks = 0;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(rules_0),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let resp2 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_prot_2"),
        Json(CreateFactionPayload {
            name: "無保護国B".into(),
            color_id: 2,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::CREATED);
    let bytes2 = axum::body::to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let json2: serde_json::Value = serde_json::from_slice(&bytes2).unwrap();
    assert_eq!(json2["protection_remaining_ticks"], 0);
}

#[tokio::test]
async fn create_faction_rechecks_cached_session_before_spending_ap() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let uid = insert_test_user(&state.pool, "replacement", "replacement_token").await;
    state.cache_user_session("old_token".into(), uid, Utc::now().timestamp() + 3600);
    let before = sqlx::query_scalar::<_, i64>("SELECT ap FROM users").fetch_one(&state.pool).await.unwrap();
    let response = create_faction(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), auth_headers("old_token"),
        Json(CreateFactionPayload { name: "stale".into(), color_id: 5, x: Some(5), y: Some(5), expected_ap_cost: None }),
    ).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(sqlx::query_as::<_, (i64, i64)>("SELECT ap, faction_id FROM users").fetch_one(&state.pool).await.unwrap(), (before, 0));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions").fetch_one(&state.pool).await.unwrap(), 0);
}

#[tokio::test]
async fn create_faction_verifies_expected_ap_cost_before_mutation() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.cost_config.write().claim_cost = 25;

    let uid = insert_test_user(&state.pool, "cost_check_u", "tok_cost_check").await;
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?").bind(uid).execute(&state.pool).await.unwrap();
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 表示額 (10) != 確定時額 (25): 409 で拒否し、AP も所属も変えない
    let mismatch = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cost_check"),
        Json(CreateFactionPayload {
            name: "金額不一致国".into(),
            color_id: 4,
            x: Some(15),
            y: Some(15),
            expected_ap_cost: Some(10),
        }),
    )
    .await;
    assert_eq!(mismatch.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(mismatch.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "create_cost_changed");
    assert_eq!(body["expected_ap_cost"], 10);
    assert_eq!(body["current_ap_cost"], 25);
    assert_eq!(
        sqlx::query_as::<_, (i64, i64)>("SELECT ap, faction_id FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        (100, 0)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );

    // 最新額 (25) で再確認して送信すると設立成功し 25 AP 消費される
    let matched = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cost_check"),
        Json(CreateFactionPayload {
            name: "金額一致国".into(),
            color_id: 4,
            x: Some(15),
            y: Some(15),
            expected_ap_cost: Some(25),
        }),
    )
    .await;
    assert_eq!(matched.status(), StatusCode::CREATED);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        75
    );
}

use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

async fn faction_actor_fixture() -> (Arc<AppState>, SocketAddr, HeaderMap, HeaderMap) {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let mut sessions = Vec::new();
    for name in ["leader", "applicant", "member", "visitor", "other"] {
        let session = rand::random::<u64>().to_string();
        insert_test_user(&state.pool, name, &session).await;
        sessions.push(session);
    }
    for sql in [
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, join_policy, created_at)
         VALUES (1, 'A', 1, 1, 1, '2026'), (1, 'B', 2, 5, 0, '2026')",
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, '2026'), (1, 3, '2026'), (2, 5, '2026')",
        "UPDATE users SET faction_id = 1 WHERE id IN (1, 3)",
        "UPDATE users SET faction_id = 2 WHERE id = 5",
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (1, 2, '2026')",
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')",
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
         VALUES (1, 1, 2, 1, '2026', 20, 30), (1, 2, 1, 5, '2026', 20, 30)",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    // 操作権限のあるセッションに切り替わったが、画面には切替前の確認情報が残っている。
    let stale = |uid: usize, fid: i64| {
        let mut headers = auth_headers(&sessions[uid - 1]);
        headers.insert("x-logout-id", auth_api::logout_id(&sessions[2]).parse().unwrap());
        headers.insert("x-expected-user-id", uid.to_string().parse().unwrap());
        headers.insert("x-expected-faction-id", fid.to_string().parse().unwrap());
        headers
    };
    (
        state,
        "127.0.0.1:12345".parse().unwrap(),
        stale(1, 1),
        stale(4, 0),
    )
}

async fn assert_actor_changed(request: impl std::future::Future<Output = Response>) {
    let response = request.await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], "actor_changed");
}

#[tokio::test]
async fn stale_faction_actor_cannot_join_or_review_requests() {
    let (state, addr, leader, visitor) = faction_actor_fixture().await;
    let app = || State(state.clone());
    let conn = ConnectInfo(addr);
    assert_actor_changed(join_faction(conn, app(), visitor.clone(), Path(2))).await;
    assert_actor_changed(request_join_faction(conn, app(), visitor, Path(1))).await;
    assert_actor_changed(accept_join_request(conn, app(), leader.clone(), Path((1, 1)))).await;
    assert_actor_changed(reject_join_request(conn, app(), leader, Path((1, 1)))).await;
    let pending: Vec<i64> = sqlx::query_scalar("SELECT user_id FROM faction_join_requests")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(pending, vec![2]);
    let unassigned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE faction_id = 0")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(unassigned, 2);

    let session = rand::random::<u64>().to_string();
    let uid = insert_test_user(&state.pool, "another", &session).await;
    let mut current = logout_headers(&session);
    current.insert("x-expected-user-id", uid.to_string().parse().unwrap());
    current.insert("x-expected-faction-id", HeaderValue::from_static("0"));
    for (key, wrong) in [("x-expected-user-id", "1"), ("x-expected-faction-id", "2")] {
        let mut stale = current.clone();
        stale.insert(key, HeaderValue::from_static(wrong));
        assert_actor_changed(join_faction(conn, app(), stale, Path(2))).await;
    }
    assert_eq!(
        join_faction(conn, app(), current, Path(2)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn stale_faction_actor_cannot_transfer_dissolve_or_change_settings() {
    let (state, addr, h, _) = faction_actor_fixture().await;
    let app = || State(state.clone());
    let conn = ConnectInfo(addr);
    assert_actor_changed(dissolve_faction(conn, app(), h.clone(), Path(1))).await;
    assert_actor_changed(transfer_faction_leader(conn, app(), h.clone(), Path(1),
        Json(TransferLeaderPayload { target_user_id: 3 }))).await;
    assert_actor_changed(update_member_permissions(conn, app(), h.clone(), Path((1, 3)),
        Json(UpdatePermissionsPayload { is_vice_leader: true }))).await;
    assert_actor_changed(rename_faction(conn, app(), h.clone(), Path(1),
        Json(RenameFactionPayload { name: "changed".into(), expected_name: Some("A".into()) }))).await;
    assert_actor_changed(update_faction_settings(conn, app(), h.clone(), Path(1),
        Json(FactionSettingsPayload { join_policy: Some(0), ..Default::default() }))).await;
    assert_actor_changed(update_auto_paint(conn, app(), h, Json(AutoPaintConfigPayload {
        expected_faction_id: Some(1), enabled: Some(true), ..Default::default()
    }))).await;
    let unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factions WHERE id=1 AND leader_user_id=1 AND name='A' AND join_policy=1)
         AND EXISTS(SELECT 1 FROM faction_members WHERE user_id=3 AND is_vice_leader=0)
         AND EXISTS(SELECT 1 FROM users WHERE id=1 AND auto_paint_enabled=0)")
        .fetch_one(&state.pool).await.unwrap();
    assert!(unchanged);
}

#[tokio::test]
async fn stale_faction_actor_cannot_resolve_ceasefire() {
    let (state, addr, h, _) = faction_actor_fixture().await;
    let app = || State(state.clone());
    let conn = ConnectInfo(addr);
    for accept in [true, false] {
        assert_actor_changed(respond_ceasefire(conn, app(), h.clone(), Path(2),
            Json(CeasefireRespondPayload {
                accept,
                expected_proposal_id: None,
                expected_terms_version: None,
                terms_display_version: None,
            }))).await;
    }
    let mut legacy = h.clone();
    legacy.remove("x-expected-user-id");
    legacy.remove("x-expected-faction-id");
    assert_actor_changed(cancel_ceasefire(conn, app(), legacy, Path(1))).await;
    assert_actor_changed(cancel_ceasefire(conn, app(), h, Path(1))).await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM ceasefire_proposals), (SELECT COUNT(*) FROM ceasefire_schedules)")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(counts, (2, 0));
}

#[test]
fn validate_faction_id_u16_reserves_0xffff_for_gpu_sea_sentinel() {
    assert_eq!(validate_faction_id_u16(1).ok(), Some(1));
    assert_eq!(validate_faction_id_u16(65534).ok(), Some(65534));
    assert!(validate_faction_id_u16(0).is_err());
    assert!(validate_faction_id_u16(65535).is_err());
    assert!(validate_faction_id_u16(65536).is_err());
}

#[tokio::test]
async fn update_faction_settings_emits_update_on_join_policy_change_and_notifies_cleared_applicants() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "leader_s", "tok_ls").await;
    let applicant = insert_test_user(&state.pool, "app_s", "tok_as").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ls"),
        Json(CreateFactionPayload { name: "SettingsFac".into(), color_id: 5, x: Some(99), y: Some(5), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SettingsFac'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 参加許可制へ変更
    let set_inv = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ls"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: Some(5),
        }),
    )
    .await;
    assert_eq!(set_inv.status(), StatusCode::OK);

    // 申請を登録し、申請者の WS チャネルを登録
    let req_resp = request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_as"),
        Path(fid),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(applicant, "tok_as".to_string(), tx);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // テスト内で連続設定変更を行うため、設定クールダウンをリセットする
    state.faction_settings_cooldown.clear();
    // color_id は同値(5)のまま join_policy を 0(自由参加)へ変更
    let set_open = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ls"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(0),
            color_id: Some(5),
        }),
    )
    .await;
    assert_eq!(set_open.status(), StatusCode::OK);

    // 申請者へメタデータ再同期通知が届くこと
    let direct_frame = rx.try_recv().expect("申請者へ再同期通知が送られるべきです");
    assert_eq!(direct_frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev: serde_json::Value = serde_json::from_slice(&direct_frame[1..]).unwrap();
    assert_eq!(ev["type"], "metadata_resync_required");

    // ブロードキャストされた faction_updated に不要な color_id が含まれないこと（一覧再取得トリガー用）
    let mut saw_plain_update = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if v.get("type").and_then(|t| t.as_str()) == Some("faction_updated")
                && v.get("color_id").is_none()
            {
                saw_plain_update = true;
            }
        }
    }
    assert!(
        saw_plain_update,
        "色変更なし・join_policy変更時は color_id 無しの faction_updated が配信されるべきです"
    );
}

#[tokio::test]
async fn join_faction_rejects_existing_member_and_approval_only_faction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "l1_ji", "tok_l1_ji").await;
    let _l2 = insert_test_user(&state.pool, "l2_ji", "tok_l2_ji").await;
    let _target = insert_test_user(&state.pool, "t_ji", "tok_t_ji").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let r1 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1_ji"),
        Json(CreateFactionPayload { name: "Fac1_JI".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::CREATED);
    let fid1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'Fac1_JI'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let r2 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l2_ji"),
        Json(CreateFactionPayload { name: "Fac2_JI".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::CREATED);
    let fid2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'Fac2_JI'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // Fac1 を参加許可制に変更 -> 直接 join_faction は 403 Forbidden
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_l1_ji"),
            Path(fid1),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let join_approval_only = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_t_ji"),
        Path(fid1),
    )
    .await;
    assert_eq!(join_approval_only.status(), StatusCode::FORBIDDEN);

    state.game_rules.write().faction_max_members = 1;
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_t_ji"), Path(fid2))
            .await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        request_join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_t_ji"), Path(fid1))
            .await.status(),
        StatusCode::CONFLICT
    );
    state.game_rules.write().faction_max_members = 2;

    // 自由参加の Fac2 に参加後、別の自由参加勢力へ直接 join_faction すると 409 Conflict
    let join2 = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_t_ji"),
        Path(fid2),
    )
    .await;
    assert_eq!(join2.status(), StatusCode::OK);

    // テスト内で連続設定変更を行うため、設定クールダウンをリセットする
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_l1_ji"),
            Path(fid1),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(0),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let join1_again = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_t_ji"),
        Path(fid1),
    )
    .await;
    assert_eq!(join1_again.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn update_faction_settings_rejects_invalid_join_policy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "jp_leader", "tok_jp_l").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_jp_l"),
        Json(CreateFactionPayload { name: "JpFaction".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'JpFaction'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for invalid in [-1i64, 3i64] {
        let resp = update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jp_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(invalid),
                color_id: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
}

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

    let resp2 = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = axum::body::to_bytes(resp2.into_body(), usize::MAX)
        .await
        .unwrap();
    let list2: Vec<serde_json::Value> = serde_json::from_slice(&body2).unwrap();
    assert_eq!(list2.len(), 1);
    assert_eq!(list2[0]["name"], "CacheTest");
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
    let stale_stored = state.store_factions_cache_if_fresh(
        1,
        epoch_before,
        Bytes::from_static(b"[{\"id\":999}]"),
    );
    assert!(!stale_stored);
    assert!(state.factions_cache.read().is_none());

    // 最新世代で取得した結果は正常に格納される
    let epoch_after = state.read_factions_cache(1, ttl).unwrap_err();
    let fresh_stored =
        state.store_factions_cache_if_fresh(1, epoch_after, Bytes::from_static(b"[]"));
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
async fn join_and_leave_faction_notify_faction_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "leader_n", "tok_leader_n").await;
    let member = insert_test_user(&state.pool, "member_n", "tok_member_n").await;
    let outsider = insert_test_user(&state.pool, "outsider_n", "tok_outsider_n").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_n"),
            Json(CreateFactionPayload { name: "自由勢力N".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '自由勢力N'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(16);
    let (tx_o, mut rx_o) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_leader_n".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_member_n".to_string(), tx_m);
    state.register_ws_user_sender(outsider, "tok_outsider_n".to_string(), tx_o);

    // 自由参加勢力に参加すると、既存メンバー（leader）に faction_member_joined が届く
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_member_n"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let frame_join = rx_l.try_recv().expect("参加時に既存メンバーへ通知が届くべきです");
    assert_eq!(frame_join.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev_join: serde_json::Value = serde_json::from_slice(&frame_join[1..]).unwrap();
    assert_eq!(ev_join["type"], "faction_member_joined");
    assert_eq!(ev_join["faction_id"], fid);
    assert_eq!(ev_join["faction_name"], "自由勢力N");
    assert_eq!(ev_join["user_id"], member);
    assert_eq!(ev_join["username"], "member_n");
    assert!(rx_m.try_recv().is_err(), "参加した本人には通知されない");
    assert!(rx_o.try_recv().is_err(), "部外者には通知されない");

    // 脱退すると、残存メンバー（leader）に faction_member_left が届く
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_member_n"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let frame_leave = rx_l.try_recv().expect("脱退時に残存メンバーへ通知が届くべきです");
    assert_eq!(frame_leave.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev_leave: serde_json::Value = serde_json::from_slice(&frame_leave[1..]).unwrap();
    assert_eq!(ev_leave["type"], "faction_member_left");
    assert_eq!(ev_leave["faction_id"], fid);
    assert_eq!(ev_leave["faction_name"], "自由勢力N");
    assert_eq!(ev_leave["user_id"], member);
    assert_eq!(ev_leave["username"], "member_n");
    assert!(rx_m.try_recv().is_err(), "脱退した本人には通知されない");
    assert!(rx_o.try_recv().is_err(), "部外者には通知されない");
}

#[tokio::test]
async fn kick_and_leader_transfer_and_permissions_notify_targets() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "leader_k", "tok_leader_k").await;
    let m1 = insert_test_user(&state.pool, "m1_k", "tok_m1_k").await;
    let m2 = insert_test_user(&state.pool, "m2_k", "tok_m2_k").await;
    let outsider = insert_test_user(&state.pool, "out_k", "tok_out_k").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Json(CreateFactionPayload { name: "通知検証藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '通知検証藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for tok in ["tok_m1_k", "tok_m2_k"] {
        assert_eq!(
            join_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Path(fid),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_1, mut rx_1) = tokio::sync::mpsc::channel(16);
    let (tx_2, mut rx_2) = tokio::sync::mpsc::channel(16);
    let (tx_o, mut rx_o) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_leader_k".to_string(), tx_l);
    state.register_ws_user_sender(m1, "tok_m1_k".to_string(), tx_1);
    state.register_ws_user_sender(m2, "tok_m2_k".to_string(), tx_2);
    state.register_ws_user_sender(outsider, "tok_out_k".to_string(), tx_o);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 副主任命 -> m1 のみに faction_permissions_updated が届き、faction_updated は自勢力メンバーにのみ届く
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path((fid, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_perm = rx_1.try_recv().expect("役職変更の対象者に通知が届くべきです");
    let ev_perm: serde_json::Value = serde_json::from_slice(&f_perm[1..]).unwrap();
    assert_eq!(ev_perm["type"], "faction_permissions_updated");
    assert_eq!(ev_perm["faction_name"], "通知検証藩");
    assert_eq!(ev_perm["user_id"], m1);
    assert_eq!(ev_perm["is_vice_leader"], true);
    assert_eq!(ev_perm["can_declare_war"], true);
    assert_eq!(ev_perm["can_manage_members"], true);
    assert!(ev_perm.get("bulk").is_none());
    for rx in [&mut rx_1, &mut rx_2, &mut rx_l] {
        let f_upd = rx.try_recv().expect("自勢力メンバーに faction_updated が届くべきです");
        let ev_upd: serde_json::Value = serde_json::from_slice(&f_upd[1..]).unwrap();
        assert_eq!(ev_upd["type"], "faction_updated");
        assert_eq!(ev_upd["faction_id"], fid);
        assert_eq!(ev_upd["faction_only"], true);
    }
    assert!(rx_o.try_recv().is_err(), "部外者には個別イベントが届かないべきです");
    let f_bcast = bcast_rx
        .try_recv()
        .expect("副主ログ公開化に伴い public_log_updated がブロードキャストされるべきです");
    let ev_bcast: serde_json::Value = serde_json::from_slice(&f_bcast[1..]).unwrap();
    assert_eq!(ev_bcast["type"], "public_log_updated");
    assert!(bcast_rx.try_recv().is_err(), "余分な全体ブロードキャストがないべきです");
    let log_vis: i64 = sqlx::query_scalar(
        "SELECT visibility FROM player_logs WHERE faction_id = ? AND category = 'faction' AND summary LIKE '% を副主に任命した' ORDER BY id DESC LIMIT 1",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_vis, crate::db::LOG_VISIBILITY_PUBLIC, "副主ログは全体公開であるべきです");

    // 2) 勢力方針でメンバー開戦許可 -> m1, m2 に faction_settings_updated と faction_updated が届き、leader には faction_updated のみ届く
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: Some(true),
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx_1, &mut rx_2] {
        let f_set = rx.try_recv().expect("勢力方針変更の通知がメンバーに届くべきです");
        let ev_set: serde_json::Value = serde_json::from_slice(&f_set[1..]).unwrap();
        assert_eq!(ev_set["type"], "faction_settings_updated");
        assert_eq!(ev_set["allow_member_declare_war_changed"], true);
        assert_eq!(ev_set["allow_member_declare_war"], true);
    }
    for rx in [&mut rx_1, &mut rx_2, &mut rx_l] {
        let f_upd = rx.try_recv().expect("自勢力メンバーに faction_updated が届くべきです");
        let ev_upd: serde_json::Value = serde_json::from_slice(&f_upd[1..]).unwrap();
        assert_eq!(ev_upd["type"], "faction_updated");
        assert_eq!(ev_upd["faction_only"], true);
    }
    assert!(rx_o.try_recv().is_err());
    assert!(bcast_rx.try_recv().is_err());

    // 3) メンバー追放 (leader が m2 を追放) -> 本人 m2 と残存メンバー m1 に届く（leader, outsider には届かない）
    assert_eq!(
        kick_member(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path(fid),
            kick_payload(&state.pool, fid, m2).await,
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx_1, &mut rx_2] {
        let f_kick = rx.try_recv().expect("追放通知が届くべきです");
        let ev_kick: serde_json::Value = serde_json::from_slice(&f_kick[1..]).unwrap();
        assert_eq!(ev_kick["type"], "faction_member_kicked");
        assert_eq!(ev_kick["faction_id"], fid);
        assert_eq!(ev_kick["user_id"], m2);
        assert_eq!(ev_kick["username"], "m2_k");
        assert_eq!(ev_kick["actor_user_id"], leader);
    }
    assert!(rx_l.try_recv().is_err(), "操作者には追放通知を送らない");
    assert!(rx_o.try_recv().is_err(), "部外者には追放通知を送らない");

    // 4) 勢力主脱退は禁止（400）、transfer_faction_leader 後に脱退すると m1 に通知が届く
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path(fid),
            Json(TransferLeaderPayload { target_user_id: m1 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_trans = rx_1.try_recv().expect("勢力主移譲通知が届くべきです");
    let ev_trans: serde_json::Value = serde_json::from_slice(&f_trans[1..]).unwrap();
    assert_eq!(ev_trans["type"], "faction_leader_transferred");
    assert_eq!(ev_trans["faction_id"], fid);
    assert_eq!(ev_trans["faction_name"], "通知検証藩");
    assert_eq!(ev_trans["new_leader_user_id"], m1);
    assert_eq!(ev_trans["new_leader_username"], "m1_k");
    assert_eq!(ev_trans["actor_user_id"], leader);

    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_k"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_left = rx_1.try_recv().expect("移譲後の元勢力主脱退通知が届くべきです");
    let ev_left: serde_json::Value = serde_json::from_slice(&f_left[1..]).unwrap();
    assert_eq!(ev_left["type"], "faction_member_left");
    assert_eq!(ev_left["user_id"], leader);
    assert!(rx_o.try_recv().is_err());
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
    // 参加通知を消化
    let _ = rx_l.try_recv();

    // 2) update_faction_settings で変更あり -> member のみに faction_settings_updated が届く
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_s"),
            Path(fid),
            Json(FactionSettingsPayload {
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
async fn permissions_update_skips_noop_and_normalizes_vice_leader() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "leader_pn", "tok_leader_pn").await;
    let m1 = insert_test_user(&state.pool, "m1_pn", "tok_m1_pn").await;
    let m2 = insert_test_user(&state.pool, "m2_pn", "tok_m2_pn").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_leader_pn"),
        Json(CreateFactionPayload { name: "権限正規化藩".into(), color_id: 6, x: Some(99), y: Some(6), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '権限正規化藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    for tok in ["tok_m1_pn", "tok_m2_pn"] {
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(tok),
            Path(fid),
        )
        .await;
    }

    let (tx_1, mut rx_1) = tokio::sync::mpsc::channel(16);
    let (tx_2, mut rx_2) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(m1, "tok_m1_pn".to_string(), tx_1);
    state.register_ws_user_sender(m2, "tok_m2_pn".to_string(), tx_2);

    // 変更なしの役職更新（初期値 false -> false）は通知されない
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_pn"),
            Path((fid, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(rx_1.try_recv().is_err(), "変更なしの場合は通知されないべきです");

    // 副主任命時は実効権限すべて true に正規化されて通知される
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_pn"),
            Path((fid, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_v: serde_json::Value = serde_json::from_slice(&rx_1.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_v["is_vice_leader"], true);
    assert_eq!(ev_v["can_declare_war"], true);
    assert_eq!(ev_v["can_ceasefire"], true);
    assert_eq!(ev_v["can_manage_members"], true);
    while rx_1.try_recv().is_ok() {}
    while rx_2.try_recv().is_ok() {}

    // 勢力方針で m2 らメンバー向け設定を変更後、同値で再実行すると m2 へ重複通知されない
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_pn"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: Some(true),
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(rx_2.try_recv().is_ok());
    while rx_2.try_recv().is_ok() {}
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_pn"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: Some(true),
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(rx_2.try_recv().is_err(), "既に同一方針の場合は重複通知されないべきです");
    let _ = m2;
}

#[tokio::test]
async fn update_faction_settings_skips_noop_and_dedups_color_plus_policy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "set_l", "tok_set_l").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_set_l"),
        Json(CreateFactionPayload { name: "SettingDedup".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SettingDedup'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 変更なし -> faction_updated はブロードキャストされない
    let noop_resp = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_set_l"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(0),
            color_id: Some(3),
        }),
    )
    .await;
    assert_eq!(noop_resp.status(), StatusCode::OK);
    assert!(
        bcast_rx.try_recv().is_err(),
        "実質変更なしの場合は faction_updated をブロードキャストしないべきです"
    );

    // 2) color_id + join_policy 同時変更 -> faction_updated が1回だけ送られ、両フィールドを含む
    let both_resp = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_set_l"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: Some(8),
        }),
    )
    .await;
    assert_eq!(both_resp.status(), StatusCode::OK);

    let mut updates = Vec::new();
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_updated" {
                updates.push(ev);
            }
        }
    }
    assert_eq!(updates.len(), 1, "同時変更時は faction_updated を1回だけ送るべきです");
    assert_eq!(updates[0]["color_id"], 8);
    assert_eq!(updates[0]["join_policy"], 1);
}

#[tokio::test]
async fn scope_mine_includes_actor_for_accept_and_kick_and_search_validates_max_length() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_lead = insert_test_user(&state.pool, "mine_lead", "tok_mine_lead").await;
    let u_app = insert_test_user(&state.pool, "mine_app", "tok_mine_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_lead"),
            Json(CreateFactionPayload { name: "本人検証藩".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE leader_user_id = ?")
        .bind(u_lead)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_lead"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_app"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 =
        sqlx::query_scalar("SELECT id FROM faction_join_requests WHERE user_id = ?")
            .bind(u_app)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    // 申請後に満員になっても申請は残り、制限解除後に承認できる。
    state.game_rules.write().faction_max_members = 1;
    let full = accept_join_request(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_mine_lead"), Path((fid, req_id)),
    ).await;
    assert_eq!(full.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(full.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap().contains("人数上限"));
    assert!(json.get("code").is_none(), "満員時は申請を失効扱いにしない");
    state.game_rules.write().faction_max_members = 0;
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_lead"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        kick_member(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_lead"),
            Path(fid),
            kick_payload(&state.pool, fid, u_app).await,
        )
        .await
        .status(),
        StatusCode::OK
    );

    let parse_summaries = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["logs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["summary"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };

    // 実行者 (mine_lead) の scope=mine に承認・追放の両ログが含まれること
    let lead_mine = parse_summaries(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_lead"),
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
    assert!(lead_mine.iter().any(|s| s.contains("に参加した（承認: mine_lead）")));
    assert!(lead_mine.iter().any(|s| s.contains("から追放された（実行: mine_lead）")));

    // 対象者 (mine_app) の scope=mine にも両ログが含まれること
    let app_mine = parse_summaries(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mine_app"),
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
    assert!(app_mine.iter().any(|s| s.contains("に参加した（承認: mine_lead）")));
    assert!(app_mine.iter().any(|s| s.contains("から追放された（実行: mine_lead）")));

    // 検索文字列 64 文字は 200 OK、65 文字は 400 Bad Request
    state.cache_admin_session(
        "adm_q_len_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_q_len_tok"));
    let ok_64 = "あ".repeat(64);
    let too_long_65 = "あ".repeat(65);
    assert_eq!(
        get_player_logs(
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
                q: Some(ok_64.clone()),
                order: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        get_player_logs(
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
                q: Some(too_long_65.clone()),
                order: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin_get_logs(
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
                q: Some(ok_64),
                order: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin_get_logs(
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
                q: Some(too_long_65),
                order: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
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
        "ゲームルールを変更した（最大 10 Tick → 100 Tick）"
    );
}

#[tokio::test]
async fn demoting_vice_leader_does_not_leave_residual_permissions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "dem_l", "tok_dem_l").await;
    let member = insert_test_user(&state.pool, "dem_m", "tok_dem_m").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dem_l"),
        Json(CreateFactionPayload { name: "副主解任国".into(), color_id: 7, x: Some(99), y: Some(7), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '副主解任国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dem_m"),
        Path(fid),
    )
    .await;

    // 一般メンバーを副主に任命する
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_dem_l"),
            Path((fid, member)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 副主は勢力主のみ任命・解任でき、実効プロフィール権限はすべて true であること
    let raw_vice: i64 = sqlx::query_scalar(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(member)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(raw_vice, 1);

    let prof_vice = load_user_profile(&state, member).await.unwrap();
    assert!(prof_vice.permissions.is_vice_leader);
    assert!(prof_vice.permissions.can_declare_war);
    assert!(prof_vice.permissions.can_ceasefire);
    assert!(prof_vice.permissions.can_manage_members);
    assert!(prof_vice.permissions.can_recolor);

    // get_faction_detail に個別権限フィールドが含まれないこと、かつ副主解任後は勢力方針の既定権限へ戻ること
    let det_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dem_l"),
        Path(fid),
    )
    .await;
    let det_bytes = axum::body::to_bytes(det_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let det_json: serde_json::Value = serde_json::from_slice(&det_bytes).unwrap();
    let m_obj = det_json["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["user_id"] == member)
        .unwrap();
    assert!(m_obj["is_vice_leader"].as_bool().unwrap());
    assert!(m_obj.get("can_declare_war").is_none());
    // テスト内で連続役職変更を行うため、役職変更クールダウンをリセットする
    state.faction_perm_cooldown.clear();
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_dem_l"),
            Path((fid, member)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let prof_demoted = load_user_profile(&state, member).await.unwrap();
    assert!(!prof_demoted.permissions.is_vice_leader);
    assert!(!prof_demoted.permissions.can_declare_war);
    assert!(!prof_demoted.permissions.can_ceasefire);
    assert!(!prof_demoted.permissions.can_manage_members);
    assert!(prof_demoted.permissions.can_recolor);
}

#[tokio::test]
async fn vice_leader_and_member_kick_role_rules() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "km_l", "tok_km_l").await;
    let vice1 = insert_test_user(&state.pool, "km_v1", "tok_km_v1").await;
    let vice2 = insert_test_user(&state.pool, "km_v2", "tok_km_v2").await;
    let plain1 = insert_test_user(&state.pool, "km_m1", "tok_km_m1").await;
    let plain2 = insert_test_user(&state.pool, "km_m2", "tok_km_m2").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_km_l"),
        Json(CreateFactionPayload { name: "相互追放禁止国".into(), color_id: 8, x: Some(99), y: Some(8), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '相互追放禁止国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    for (i, tok) in [
        "tok_km_v1",
        "tok_km_v2",
        "tok_km_m1",
        "tok_km_m2",
    ]
    .iter()
    .enumerate()
    {
        join_faction(
            ConnectInfo(addr_for((i + 2) as u8)),
            State(state.clone()),
            auth_headers(tok),
            Path(fid),
        )
        .await;
    }

    for (i, uid) in [vice1, vice2].iter().enumerate() {
        assert_eq!(
            update_member_permissions(
                ConnectInfo(addr_for((i + 10) as u8)),
                State(state.clone()),
                auth_headers("tok_km_l"),
                Path((fid, *uid)),
                Json(UpdatePermissionsPayload {
                    is_vice_leader: true,
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    // 一般メンバーによる追放は 403
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(20)),
            State(state.clone()),
            auth_headers("tok_km_m1"),
            Path(fid),
            kick_payload(&state.pool, fid, plain2).await,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 副主->別副主の追放は 403、副主->一般メンバーの追放は 200
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(23)),
            State(state.clone()),
            auth_headers("tok_km_v1"),
            Path(fid),
            kick_payload(&state.pool, fid, vice2).await,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(24)),
            State(state.clone()),
            auth_headers("tok_km_v1"),
            Path(fid),
            kick_payload(&state.pool, fid, plain1).await,
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 勢力主->副主の追放は 200
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(25)),
            State(state.clone()),
            auth_headers("tok_km_l"),
            Path(fid),
            kick_payload(&state.pool, fid, vice2).await,
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn kick_leave_and_reject_do_not_block_rejoin_and_dissolve_cleans_cooldowns() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "cd_l1", "tok_cd_l1").await;
    let _l2 = insert_test_user(&state.pool, "cd_l2", "tok_cd_l2").await;
    let u_kicked = insert_test_user(&state.pool, "cd_u1", "tok_cd_u1").await;
    let u_rej = insert_test_user(&state.pool, "cd_u2", "tok_cd_u2").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_cd_l1"),
        Json(CreateFactionPayload { name: "追放解放国A".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        auth_headers("tok_cd_l2"),
        Json(CreateFactionPayload { name: "追放解放国B".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '追放解放国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '追放解放国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_cd_u1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1) u_kicked を追放しても即座に同一勢力（自由参加）や別勢力へ参加でき、脱退後の再参加も即時可能
    let old_gen = member_joined_gen(&state.pool, fid_a, u_kicked).await;
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_cd_l1"),
            Path(fid_a),
            Json(KickPayload {
                user_id: u_kicked,
                expected_joined_gen: Some(old_gen),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_cd_u1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 再加入後の世代は旧世代と異なり再利用されない
    let rejoin_gen = member_joined_gen(&state.pool, fid_a, u_kicked).await;
    assert!(rejoin_gen > old_gen);
    // 旧加入回の確認は 409 で拒否され、所属・塗り記録・自動塗り設定が変更されない
    state.board.write().set_painter_in_place(5, 5, u_kicked as u32);
    sqlx::query("UPDATE users SET auto_paint_enabled = 1 WHERE id = ?")
        .bind(u_kicked)
        .execute(&state.pool)
        .await
        .unwrap();
    let stale_kick = kick_member(
        ConnectInfo(addr_for(15)),
        State(state.clone()),
        auth_headers("tok_cd_l1"),
        Path(fid_a),
        Json(KickPayload {
            user_id: u_kicked,
            expected_joined_gen: Some(old_gen),
        }),
    )
    .await;
    assert_eq!(stale_kick.status(), StatusCode::CONFLICT);
    let (still_fid, still_auto): (i64, i64) =
        sqlx::query_as("SELECT faction_id, auto_paint_enabled FROM users WHERE id = ?")
            .bind(u_kicked)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(still_fid, fid_a);
    assert_eq!(still_auto, 1);
    assert_eq!(state.board.read().painter_at(5, 5), u_kicked as u32);
    sqlx::query("UPDATE users SET auto_paint_enabled = 0 WHERE id = ?")
        .bind(u_kicked)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_cd_u1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(7)),
            State(state.clone()),
            auth_headers("tok_cd_u1"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(8)),
            State(state.clone()),
            auth_headers("tok_cd_u1"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2) fid_a を参加許可制にして u_rej の申請を拒否 -> 同一勢力再申請は申請インターバル (429)、自由参加に切替後は即参加可能
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(9)),
            State(state.clone()),
            auth_headers("tok_cd_l1"),
            Path(fid_a),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_cd_u2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(u_rej)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        reject_join_request(
            ConnectInfo(addr_for(11)),
            State(state.clone()),
            auth_headers("tok_cd_l1"),
            Path((fid_a, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_cd_u2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    // 拒否直後でも別勢力 fid_b への参加は即可能
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(13)),
            State(state.clone()),
            auth_headers("tok_cd_u2"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 3) 勢力主脱退は 400 で拒否され、勢力解散で申請インターバルが掃除される
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(14)),
            State(state.clone()),
            auth_headers("tok_cd_l1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr_for(15)),
            State(state.clone()),
            auth_headers("tok_cd_l1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let jrc_after_empty: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE faction_id = ?",
    )
    .bind(fid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(jrc_after_empty, 0);
}

#[tokio::test]
async fn allow_member_recolor_and_can_recolor_permissions_work_and_notify_privately() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "rc_api_l", "tok_rc_api_l").await;
    let m1 = insert_test_user(&state.pool, "rc_api_m1", "tok_rc_api_m1").await;
    let _other = insert_test_user(&state.pool, "rc_api_oth", "tok_rc_api_oth").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_rc_api_l"),
        Json(CreateFactionPayload { name: "色変更方針国".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '色変更方針国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        auth_headers("tok_rc_api_m1"),
        Path(fid),
    )
    .await;

    // 新規設立時のデフォルトは allow_auto_paint = true, allow_member_recolor = true, 開戦 = false（停戦は常に主・副主のみ）
    let prof_default = load_user_profile(&state, m1).await.unwrap();
    assert!(prof_default.faction_allow_auto_paint);
    assert!(prof_default.faction_allow_member_recolor);
    assert!(!prof_default.faction_allow_member_declare_war);
    assert!(prof_default.permissions.can_recolor);
    assert!(!prof_default.permissions.can_declare_war);
    assert!(!prof_default.permissions.can_ceasefire);

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let (tx_m1, mut rx_m1) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(m1, "tok_rc_api_m1".to_string(), tx_m1);

    // メンバー開戦を true へ変更 -> 全体ブロードキャストせず、自勢力メンバーにのみ通知され m1 の開戦権限が有効化（停戦権限は付与されない）
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(9)),
            State(state.clone()),
            auth_headers("tok_rc_api_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: Some(true),
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(bcast_rx.try_recv().is_err());
    let mut m1_open_events = Vec::new();
    while let Ok(bytes) = rx_m1.try_recv() {
        m1_open_events.push(serde_json::from_slice::<serde_json::Value>(&bytes[1..]).unwrap());
    }
    assert!(m1_open_events.iter().any(|ev| ev["type"] == "faction_settings_updated"
        && ev["allow_member_declare_war_changed"] == true
        && ev["allow_member_declare_war"] == true));
    let prof_open = load_user_profile(&state, m1).await.unwrap();
    assert!(prof_open.permissions.can_declare_war);
    assert!(!prof_open.permissions.can_ceasefire);
    state.clear_faction_cooldowns(fid);

    // allow_member_recolor のみ false へ変更 -> 全体ブロードキャストせず、自勢力メンバーにのみ通知・ログ記録
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_rc_api_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: Some(false),
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "allow_member_recolor のみ変更では全体ブロードキャストしないべきです"
    );
    let mut m1_events = Vec::new();
    while let Ok(bytes) = rx_m1.try_recv() {
        m1_events.push(serde_json::from_slice::<serde_json::Value>(&bytes[1..]).unwrap());
    }
    assert!(m1_events.iter().any(|ev| ev["type"] == "faction_settings_updated"
        && ev["allow_member_recolor_changed"] == true
        && ev["allow_member_recolor"] == false));
    assert!(m1_events
        .iter()
        .any(|ev| ev["type"] == "faction_updated" && ev["faction_only"] == true));

    let prof_restricted = load_user_profile(&state, m1).await.unwrap();
    assert!(!prof_restricted.faction_allow_member_recolor);
    assert!(!prof_restricted.permissions.can_recolor);

    // 副主任命で m1 の実効色変更権限が true になり、解任で false に戻る
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_rc_api_l"),
            Path((fid, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(load_user_profile(&state, m1).await.unwrap().permissions.can_recolor);

    state.faction_perm_cooldown.clear();
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_rc_api_l"),
            Path((fid, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(!load_user_profile(&state, m1).await.unwrap().permissions.can_recolor);

    // 外部ユーザーには方針変更ログは見えないが、メンバーには見える
    let oth_logs_resp = get_player_logs(
        ConnectInfo(addr_for(6)),
        State(state.clone()),
        auth_headers("tok_rc_api_oth"),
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
    .await;
    let oth_bytes = axum::body::to_bytes(oth_logs_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let oth_json: serde_json::Value = serde_json::from_slice(&oth_bytes).unwrap();
    assert!(!oth_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["summary"].as_str().unwrap().contains("マス色変更許可")));
}

#[tokio::test]
async fn vice_leader_cannot_change_faction_color_but_can_change_join_policy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "vl_set_l", "tok_vl_set_l").await;
    let vice = insert_test_user(&state.pool, "vl_set_v", "tok_vl_set_v").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_vl_set_l"),
        Json(CreateFactionPayload { name: "勢力主限定設定国".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 =
        sqlx::query_scalar("SELECT id FROM factions WHERE name = '勢力主限定設定国'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    join_faction(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        auth_headers("tok_vl_set_v"),
        Path(fid),
    )
    .await;
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_vl_set_l"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 副主による代表色変更は 403、参加方針変更は 200
    let color_resp = update_faction_settings(
        ConnectInfo(addr_for(4)),
        State(state.clone()),
        auth_headers("tok_vl_set_v"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: None,
            color_id: Some(15),
        }),
    )
    .await;
    assert_eq!(color_resp.status(), StatusCode::FORBIDDEN);

    let policy_resp = update_faction_settings(
        ConnectInfo(addr_for(5)),
        State(state.clone()),
        auth_headers("tok_vl_set_v"),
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
    assert_eq!(policy_resp.status(), StatusCode::OK);
    let updated_policy: i64 =
        sqlx::query_scalar("SELECT join_policy FROM factions WHERE id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(updated_policy, 1);

    // 副主による自動塗り・メンバー権限方針のみの変更は 200（参加方針変更でクールダウンに入るためリセット）
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_vl_set_v"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: Some(true),
                allow_member_recolor: Some(false),
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 勢力主による代表色・参加方針の変更は 200
    // テスト内で連続設定変更を行うため、設定クールダウンをリセットする
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(7)),
            State(state.clone()),
            auth_headers("tok_vl_set_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(2),
                color_id: Some(15),
            }),
        )
        .await
        .status(),
        StatusCode::OK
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
async fn leader_cannot_leave_must_transfer_or_dissolve() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_leader = insert_test_user(&state.pool, "tr_leader", "tok_tr_leader").await;
    let u_member = insert_test_user(&state.pool, "tr_member", "tok_tr_member").await;
    let u_outsider = insert_test_user(&state.pool, "tr_outsider", "tok_tr_out").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_leader"),
            Json(CreateFactionPayload {
                name: "移譲検証藩".into(),
                color_id: 21,
                x: Some(50),
                y: Some(50),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '移譲検証藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_member"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1) 勢力主はそのまま脱退できない
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_leader"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 2) 非勢力主・自己移譲・部外者への移譲は拒否される
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_member"),
            Path(fid),
            Json(TransferLeaderPayload {
                target_user_id: u_member,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_leader"),
            Path(fid),
            Json(TransferLeaderPayload {
                target_user_id: u_leader,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_leader"),
            Path(fid),
            Json(TransferLeaderPayload {
                target_user_id: u_outsider,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 3) メンバーへの移譲成功：新勢力主が全権限を持ち、元勢力主は一般メンバーへ降格して脱退可能
    let res = transfer_faction_leader(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_leader"),
        Path(fid),
        Json(TransferLeaderPayload {
            target_user_id: u_member,
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let cur_leader: i64 =
        sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cur_leader, u_member);

    let new_vice: i64 = sqlx::query_scalar(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(u_member)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(new_vice, 0);

    let old_vice: i64 = sqlx::query_scalar(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(u_leader)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(old_vice, 0);

    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tr_leader"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn join_policy_closed_blocks_join_and_requests_and_clears_pending() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "jp_closed_l", "tok_jpc_l").await;
    let vice = insert_test_user(&state.pool, "jp_closed_v", "tok_jpc_v").await;
    let applicant = insert_test_user(&state.pool, "jp_closed_a", "tok_jpc_a").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_jpc_l"),
        Json(CreateFactionPayload {
            name: "参加禁止検証国".into(),
            color_id: 4,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '参加禁止検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 副主を自由参加中に加入・任命
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_v"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1) 勢力主および副主が join_policy を変更でき、副主が参加禁止 (2) へ変更できること
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_v"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(2),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2) 参加禁止勢力に対して join_faction / request_join_faction の双方が 403 で拒否されること
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 3) 参加許可制 (1) で申請と未読通知を作成した状態から参加禁止 (2) に変更した際のクリーンアップを検証
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let (items_before, unread_before) =
        crate::db::list_user_notifications(&state.pool, 1, leader, 60)
            .await
            .unwrap();
    let unread_join_before = items_before
        .iter()
        .filter(|n| n.action_kind.as_deref() == Some("join_request") && !n.read)
        .count();
    assert_eq!(unread_join_before, 1);
    assert_eq!(unread_before, 2);

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel::<Bytes>(8);
    state.register_ws_user_sender(applicant, "tok_jpc_a".into(), tx_app);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(2),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let pending_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pending_cnt, 0, "参加禁止へ変更時は保留中の参加申請が削除されるべきです");

    let mut got_resync = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "metadata_resync_required" {
                got_resync = true;
            }
        }
    }
    assert!(got_resync, "申請削除された申請者へ metadata_resync_required が届くべきです");

    let (items_after, unread_after) =
        crate::db::list_user_notifications(&state.pool, 1, leader, 60)
            .await
            .unwrap();
    let unread_join_after = items_after
        .iter()
        .filter(|n| n.action_kind.as_deref() == Some("join_request") && !n.read)
        .count();
    assert_eq!(
        unread_join_after, 0,
        "申請削除に伴い自勢力管理者の未読参加申請通知が既読化されるべきです"
    );
    assert_eq!(unread_after, 1);

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = ? AND summary LIKE '%参加方針を「参加禁止」に変更%'",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 2, "参加禁止への変更行動ログが2回分記録されるべきです");

    let mut got_faction_updated_closed = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_updated" && ev["faction_id"] == fid && ev["join_policy"] == 2 {
                got_faction_updated_closed = true;
            }
        }
    }
    assert!(
        got_faction_updated_closed,
        "参加禁止への変更時に join_policy=2 を含む faction_updated がブロードキャストされるべきです"
    );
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
async fn policy_change_clears_invalidated_rows_cooldowns_and_notifies_applicants() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "pol_l", "tok_pol_l").await;
    let app1 = insert_test_user(&state.pool, "pol_a1", "tok_pol_a1").await;
    let app2 = insert_test_user(&state.pool, "pol_a2", "tok_pol_a2").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.34.0.{}:12345", last).parse().unwrap()
    };

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_pol_l"),
            Json(CreateFactionPayload {
                name: "方針変更テスト国".into(),
                color_id: 12,
                x: Some(15),
                y: Some(15),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 =
        sqlx::query_scalar("SELECT id FROM factions WHERE name = '方針変更テスト国'")
            .fetch_one(&state.pool)
            .await
            .unwrap();

    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_pol_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // app1 は申請中、app2 は申請後取り下げ済み（論理失効行のみ存在）
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_pol_a1"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_pol_a2"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        cancel_join_request(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_pol_a2"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let (tx_a1, mut rx_a1) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(app1, "tok_pol_a1".to_string(), tx_a1);

    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_pol_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(2),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 未処理申請・論理失効済み行ともに全削除され、app1 のクールダウンも解除される
    let req_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(req_cnt, 0);
    let cd_app1: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(app1)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cd_app1, 0);

    let mut evs = Vec::new();
    while let Ok(frame) = rx_a1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            evs.push(serde_json::from_slice::<serde_json::Value>(&frame[1..]).unwrap());
        }
    }
    assert!(evs.iter().any(|e| e["type"] == "metadata_resync_required"));
    assert!(evs.iter().any(|e| {
        e["type"] == "faction_join_request_invalidated"
            && e["reason"] == "policy_changed"
            && e["faction_id"] == fid
            && e["join_policy"] == 2
    }));

    let (notifs_a1, _) = crate::db::list_user_notifications(&state.pool, 1, app1, 20)
        .await
        .unwrap();
    assert!(
        notifs_a1
            .iter()
            .any(|n| n.title == "参加申請取り消し" && n.message.contains("参加禁止")),
        "申請者へ永続通知が保存されるべきです: {:?}",
        notifs_a1
    );

    // 未処理申請 0 件の状態で許可制 -> 自由参加へ切り替えた際も過去の論理失効行は掃除される
    sqlx::query("UPDATE factions SET join_policy = ? WHERE id = ?")
        .bind(JOIN_POLICY_APPROVAL)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, invalidated_reason, created_at) VALUES (?, ?, 'cancelled', '2026-01-01T00:00:00Z')",
    )
    .bind(fid)
    .bind(app2)
    .execute(&state.pool)
    .await
    .unwrap();
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(7)),
            State(state.clone()),
            auth_headers("tok_pol_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(0),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_cnt2: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(req_cnt2, 0);
}

#[tokio::test]
async fn vice_leader_leave_kick_and_secede_mark_old_action_notifications_read() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(4);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    // 勢力1の領域と中核を配置（分離独立テスト用）
    for (x, y, core, painter) in [
        (10usize, 10usize, true, 1u32),
        (11, 10, false, 1),
        (12, 10, false, 4),
        (13, 10, false, 4),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(core);
        board.cell_painters[idx] = painter;
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let season_id = state.current_season_id();

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, ?, '本家', 1, 1, 4, 1, ?)",
    )
    .bind(season_id)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    for (uid, uname, tok, is_vice) in [
        (1i64, "leader_n", "tok_ln", 0i64),
        (2, "vice_leave", "tok_vl", 1),
        (3, "vice_kick", "tok_vk", 1),
        (4, "vice_secede", "tok_vs", 1),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 1, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, unixepoch('2099-01-01T00:00:00Z'), ?)",
        )
        .bind(hash_session_token(tok))
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, ?, ?, ?)",
        )
        .bind(uid)
        .bind(is_vice)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        if is_vice == 1 {
            sqlx::query(
                "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, is_read, created_at) VALUES (?, ?, 'diplomacy', '停戦提案', '未読通知', 'ceasefire_offer', 99, 0, ?)",
            )
            .bind(season_id)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
    }

    let addr: SocketAddr = "127.0.0.1:12348".parse().unwrap();
    // 1) 副主が脱退
    let r_leave = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_vl"),
        Path(1),
    )
    .await;
    assert_eq!(r_leave.status(), StatusCode::OK);

    // 2) 副主が追放
    let r_kick = kick_member(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ln"),
        Path(1),
        kick_payload(&state.pool, 1, 3).await,
    )
    .await;
    assert_eq!(r_kick.status(), StatusCode::OK);

    // 3) 副主が分離独立
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 0;
        rules.secession_ap_cost = 0;
        rules.secession_min_ticks = 0;
    }
    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev = state.board.read().preview_secession(1, 4, min_pct, max_pct);
    let confirm_tok = crate::api::secession::secession_confirmation_token(
        "tok_vs",
        season_id,
        4,
        1,
        min_pct,
        max_pct,
        prev.estimated_min_secede_cells,
        prev.estimated_max_secede_cells,
    );
    let r_secede = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_vs"),
        Path(1),
        Json(crate::api::secession::SecedePayload {
            name: "新勢力".into(),
            expected_ap_cost: Some(0),
            color_id: 5,
            confirmation_token: Some(confirm_tok),
        }),
    )
    .await;
    assert_eq!(r_secede.status(), StatusCode::CREATED);

    let unread_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = ? AND user_id IN (2, 3, 4) AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_left, 0, "脱退・追放・分離独立した副主の旧要対応通知はすべて既読化されるべきです");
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
async fn faction_create_leave_and_alliance_leave_verify_session_and_expected_faction() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let mut ip_seq = 1u8;
    let mut next_addr = || -> SocketAddr {
        ip_seq += 1;
        SocketAddr::from(([127, 0, 2, ip_seq], 12345))
    };

    let u_a = insert_test_user(&state.pool, "actor_a", "tok_actor_a").await;
    let u_b = insert_test_user(&state.pool, "actor_b", "tok_actor_b").await;
    let u_c = insert_test_user(&state.pool, "actor_c", "tok_actor_c").await;

    let actor_headers = |token: &str, logout_token: &str, expected_fid: i64| {
        let mut h = auth_headers(token);
        let lid = hash_session_token(&format!("logout:{logout_token}"));
        h.insert("x-logout-id", HeaderValue::from_str(&lid).unwrap());
        h.insert("x-expected-faction-id", HeaderValue::from_str(&expected_fid.to_string()).unwrap());
        h
    };

    // 1. 勢力設立: セッション不一致・期待所属不一致・片側ヘッダーのみは 409 で変更しない
    let ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(u_a).fetch_one(&state.pool).await.unwrap();
    let bad_session = create_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_b", 0),
        Json(CreateFactionPayload { name: "誤セッション国".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
    ).await;
    assert_eq!(bad_session.status(), StatusCode::CONFLICT);
    let bad_faction = create_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_a", 99),
        Json(CreateFactionPayload { name: "誤所属国".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
    ).await;
    assert_eq!(bad_faction.status(), StatusCode::CONFLICT);
    let partial_header = create_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        logout_headers("tok_actor_a"),
        Json(CreateFactionPayload { name: "片側ヘッダー国".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
    ).await;
    assert_eq!(partial_header.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = ?").bind(u_a).fetch_one(&state.pool).await.unwrap(),
        ap_before,
    );
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM factions").fetch_one(&state.pool).await.unwrap(), 0);

    // 正常: 無所属 (expected_fid = 0) と本人セッション一致なら設立できる
    let ok_create = create_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_a", 0),
        Json(CreateFactionPayload { name: "照合国A".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
    ).await;
    assert_eq!(ok_create.status(), StatusCode::CREATED);
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '照合国A'")
        .fetch_one(&state.pool).await.unwrap();

    // 旧クライアント（両ヘッダー未送信）は引き続き設立できる
    let legacy_create = create_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        auth_headers("tok_actor_c"),
        Json(CreateFactionPayload { name: "旧クライアント国".into(), color_id: 2, x: Some(20), y: Some(20), expected_ap_cost: None }),
    ).await;
    assert_eq!(legacy_create.status(), StatusCode::CREATED);
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧クライアント国'")
        .fetch_one(&state.pool).await.unwrap();

    // 2. 勢力脱退: B が fid_a に参加後、セッション不一致・期待所属不一致は 409 で脱退しない
    assert_eq!(
        join_faction(ConnectInfo(next_addr()), State(state.clone()), auth_headers("tok_actor_b"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    let mut renamed = actor_headers("tok_actor_b", "tok_actor_b", fid_a);
    renamed.insert("x-confirmed-names", HeaderValue::from_static("b2xk.bmFtZQ=="));
    assert_eq!(leave_faction(ConnectInfo(next_addr()), State(state.clone()), renamed, Path(fid_a))
        .await.status(), StatusCode::CONFLICT);
    let bad_leave_sess = leave_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_b", "tok_actor_a", fid_a),
        Path(fid_a),
    ).await;
    assert_eq!(bad_leave_sess.status(), StatusCode::CONFLICT);
    let bad_leave_fid = leave_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_b", "tok_actor_b", fid_c),
        Path(fid_a),
    ).await;
    assert_eq!(bad_leave_fid.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT faction_id FROM users WHERE id = ?").bind(u_b).fetch_one(&state.pool).await.unwrap(),
        fid_a,
    );
    let ok_leave = leave_faction(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_b", "tok_actor_b", fid_a),
        Path(fid_a),
    ).await;
    assert_eq!(ok_leave.status(), StatusCode::OK);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT faction_id FROM users WHERE id = ?").bind(u_b).fetch_one(&state.pool).await.unwrap(),
        0,
    );

    // 3. 同盟脱退: A が同盟設立後、セッション不一致・期待所属不一致は 409 で脱退しない
    assert_eq!(
        change_alliance(
            ConnectInfo(next_addr()), State(state.clone()),
            actor_headers("tok_actor_a", "tok_actor_a", fid_a),
            Json(crate::api::alliances::AllianceAction::Create { name: "照合同盟".into(), color_id: 3 }),
        ).await.status(),
        StatusCode::OK
    );
    let aid: i64 = sqlx::query_scalar("SELECT id FROM alliances WHERE name = '照合同盟'")
        .fetch_one(&state.pool).await.unwrap();
    let bad_ally_sess = change_alliance(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_c", fid_a),
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid }),
    ).await;
    assert_eq!(bad_ally_sess.status(), StatusCode::CONFLICT);
    let bad_ally_fid = change_alliance(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_a", fid_c),
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid }),
    ).await;
    assert_eq!(bad_ally_fid.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM alliance_members WHERE alliance_id = ? AND faction_id = ?")
            .bind(aid).bind(fid_a).fetch_one(&state.pool).await.unwrap(),
        1,
    );
    let ok_ally_leave = change_alliance(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_a", fid_a),
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid }),
    ).await;
    assert_eq!(ok_ally_leave.status(), StatusCode::OK);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM alliance_members WHERE alliance_id = ? AND faction_id = ?")
            .bind(aid).bind(fid_a).fetch_one(&state.pool).await.unwrap(),
        0,
    );
    let _ = u_c;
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

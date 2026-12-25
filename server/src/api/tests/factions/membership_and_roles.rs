use super::*;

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
        Json(FactionSettingsPayload { expected_join_policy: None, join_policy: Some(0), ..Default::default() }))).await;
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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
        "SELECT visibility FROM player_logs WHERE faction_id = ? AND category = 'faction' AND summary LIKE '% 副主任命' ORDER BY id DESC LIMIT 1",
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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
    assert!(lead_mine.iter().any(|s| s.contains("参加（承認:mine_lead）")));
    assert!(lead_mine.iter().any(|s| s.contains("追放（実行:mine_lead）")));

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
    assert!(app_mine.iter().any(|s| s.contains("参加（承認:mine_lead）")));
    assert!(app_mine.iter().any(|s| s.contains("追放（実行:mine_lead）")));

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
                expected_join_policy: None,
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

    let rejoin_addr = "127.0.0.2:12345".parse().unwrap();
    let joined = member_joined_gen(&state.pool, fid, u_member).await;
    let mut stale = auth_headers("tok_tr_leader");
    stale.insert("x-expected-joined-gen", joined.to_string().parse().unwrap());
    let mut leaving = auth_headers("tok_tr_member");
    leaving.insert("x-expected-joined-gen", joined.to_string().parse().unwrap());
    assert_eq!(leave_faction(ConnectInfo(rejoin_addr), State(state.clone()), leaving.clone(), Path(fid)).await.status(), StatusCode::OK);
    assert_eq!(join_faction(ConnectInfo(rejoin_addr), State(state.clone()), auth_headers("tok_tr_member"), Path(fid)).await.status(), StatusCode::OK);
    state.board.write().set_painter_in_place(5, 5, u_member as u32);
    sqlx::query("UPDATE users SET auto_paint_enabled = 1 WHERE id = ?")
        .bind(u_member).execute(&state.pool).await.unwrap();
    let notices = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(leave_faction(ConnectInfo(rejoin_addr), State(state.clone()), leaving, Path(fid)).await.status(), StatusCode::CONFLICT);
    assert_eq!(transfer_faction_leader(ConnectInfo(rejoin_addr), State(state.clone()), stale.clone(), Path(fid),
        Json(TransferLeaderPayload { target_user_id: u_member })).await.status(), StatusCode::CONFLICT);
    assert_eq!(update_member_permissions(ConnectInfo(rejoin_addr), State(state.clone()), stale, Path((fid, u_member)),
        Json(UpdatePermissionsPayload { is_vice_leader: true })).await.status(), StatusCode::CONFLICT);

    assert_eq!(state.board.read().painter_at(5, 5), u_member as u32);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT auto_paint_enabled FROM users WHERE id = ?")
        .bind(u_member).fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&state.pool).await.unwrap(), notices);
    let mut fresh = auth_headers("tok_tr_leader");
    fresh.insert("x-expected-joined-gen", member_joined_gen(&state.pool, fid, u_member)
        .await.to_string().parse().unwrap());
    assert_eq!(update_member_permissions(ConnectInfo(rejoin_addr), State(state.clone()), fresh.clone(), Path((fid, u_member)),
        Json(UpdatePermissionsPayload { is_vice_leader: true })).await.status(), StatusCode::OK);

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

    // 履歴だけが書けない場合も移譲は未確定で、同じ操作を再試行できる。
    sqlx::query("CREATE TRIGGER fail_transfer BEFORE INSERT ON user_notifications
                 WHEN NEW.title = '勢力主就任' BEGIN SELECT RAISE(ABORT, 'blocked'); END")
        .execute(&state.pool).await.unwrap();
    let failed = transfer_faction_leader(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_tr_leader"), Path(fid),
        Json(TransferLeaderPayload { target_user_id: u_member }),
    ).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid).fetch_one(&state.pool).await.unwrap(), u_leader);
    sqlx::query("DROP TRIGGER fail_transfer").execute(&state.pool).await.unwrap();

    // 3) メンバーへの移譲成功：新勢力主が全権限を持ち、元勢力主は一般メンバーへ降格して脱退可能
    let res = transfer_faction_leader(
        ConnectInfo(addr),
        State(state.clone()),
        fresh,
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
    let (history, _) = crate::db::list_user_notifications(&state.pool, 1, u_member, 100).await.unwrap();
    assert_eq!(history.iter().filter(|n| n.title == "勢力主就任").count(), 1);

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
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid, expected_member_id: None }),
    ).await;
    assert_eq!(bad_ally_sess.status(), StatusCode::CONFLICT);
    let bad_ally_fid = change_alliance(
        ConnectInfo(next_addr()), State(state.clone()),
        actor_headers("tok_actor_a", "tok_actor_a", fid_c),
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid, expected_member_id: None }),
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
        Json(crate::api::alliances::AllianceAction::Leave { alliance_id: aid, expected_member_id: None }),
    ).await;
    assert_eq!(ok_ally_leave.status(), StatusCode::OK);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM alliance_members WHERE alliance_id = ? AND faction_id = ?")
            .bind(aid).bind(fid_a).fetch_one(&state.pool).await.unwrap(),
        0,
    );
    let _ = u_c;
}

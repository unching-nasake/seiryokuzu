use super::*;

#[tokio::test]
async fn join_request_changes_reach_all_applicant_connections_and_managers_only() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let conn = ConnectInfo("127.0.0.1:12345".parse().unwrap());
    let session = rand::random::<u64>().to_string();
    let applicant = insert_test_user(&state.pool, "applicant", &session).await;
    let leader = insert_test_user(&state.pool, "leader", &rand::random::<u64>().to_string()).await;
    sqlx::query("INSERT INTO factions (season_id, name, color_id, leader_user_id, join_policy, created_at)
                 VALUES (1, 'A', 1, ?, 1, '2026')")
        .bind(leader).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, '2026')")
        .bind(leader).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(leader).execute(&state.pool).await.unwrap();

    let subscribe = |uid, key| {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        state.register_ws_user_sender(uid, key, tx);
        rx
    };
    let mut tabs = [subscribe(applicant, session.clone()), subscribe(applicant, session.clone())];
    let mut manager = subscribe(leader, rand::random::<u64>().to_string());
    let mut other = subscribe(99, rand::random::<u64>().to_string());
    for (cancel, kind) in [(false, "faction_join_request_created"), (true, "faction_join_request_invalidated")] {
        let response = if cancel {
            cancel_join_request(conn, State(state.clone()), auth_headers(&session), Path(1)).await
        } else {
            request_join_faction(conn, State(state.clone()), auth_headers(&session), Path(1)).await
        };
        assert_eq!(response.status(), StatusCode::OK);
        for rx in tabs.iter_mut().chain(std::iter::once(&mut manager)) {
            let mut count = 0;
            while let Ok(frame) = rx.try_recv() {
                assert_eq!(frame[0], crate::protocol::OP_SERVER_EVENT_JSON);
                let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if event["type"] == kind {
                    assert_eq!(event["user_id"], applicant);
                    assert_eq!(event["faction_id"], 1);
                    if cancel {
                        assert_eq!(event["reason"], "cancelled");
                    }
                    count += 1;
                }
            }
            assert_eq!(count, 1, "{kind}");
        }
        assert!(other.try_recv().is_err());
    }
}

#[tokio::test]
async fn create_faction_clears_pending_join_requests_and_blocks_cross_faction_abduction() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader_x = insert_test_user(&state.pool, "leader_x", "tok_x").await;
    let applicant_a = insert_test_user(&state.pool, "applicant_a", "tok_a").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. リーダーXが勢力Xを設立（参加許可制）
    let resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_x"),
        Json(CreateFactionPayload { name: "FactionX".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);

    let fid_x: i64 = sqlx::query("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_x)
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("faction_id");

    let now = Utc::now().to_rfc3339();
    // 2. プレイヤーAが勢力Xへ参加申請を出す
    let req_res = sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(fid_x)
    .bind(applicant_a)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let req_id = req_res.last_insert_rowid();

    // 3. その後プレイヤーAが自分で勢力Yを設立する -> 未処理申請が削除されるはず
    let resp_y = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CreateFactionPayload { name: "FactionY".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(resp_y.status(), StatusCode::CREATED);

    let fid_y: i64 = sqlx::query("SELECT faction_id FROM users WHERE id = ?")
        .bind(applicant_a)
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("faction_id");
    assert_ne!(fid_y, 0);

    let remaining_reqs: i64 = sqlx::query(
        "SELECT COUNT(*) AS cnt FROM faction_join_requests WHERE user_id = ? AND invalidated_reason IS NULL",
    )
    .bind(applicant_a)
    .fetch_one(&state.pool)
    .await
    .unwrap()
    .get("cnt");
    assert_eq!(
        remaining_reqs, 0,
        "勢力設立時に有効な参加申請が無効化されているべきです"
    );

    // 論理失効済み申請への承認も 409 Conflict で拒否されること
    let accept_inv_resp = accept_join_request(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_x"),
        Path((fid_x, req_id)),
    )
    .await;
    assert_invalidated_request(accept_inv_resp).await;

    // 4. 直接残存申請レコードを挿入したケースでも accept_join_request が 409 Conflict で強制引き抜きを拒否することを確認
    sqlx::query("DELETE FROM faction_join_requests WHERE id = ?")
        .bind(req_id)
        .execute(&state.pool)
        .await
        .unwrap();
    let stale_req_id = sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(fid_x)
    .bind(applicant_a)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    assert_ne!(stale_req_id, req_id);

    let accept_resp = accept_join_request(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_x"),
        Path((fid_x, stale_req_id)),
    )
    .await;
    assert_invalidated_request(accept_resp).await;

    let still_fid_y: i64 = sqlx::query("SELECT faction_id FROM users WHERE id = ?")
        .bind(applicant_a)
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("faction_id");
    assert_eq!(
        still_fid_y, fid_y,
        "勢力Yのリーダーが勢力Xへ強制移動されてはいけません"
    );
}

#[tokio::test]
async fn leave_faction_and_admin_delete_user_cleanup_join_requests() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "inv_leader", "tok_il").await;
    let applicant1 = insert_test_user(&state.pool, "inv_target", "tok_it").await;
    let applicant2 = insert_test_user(&state.pool, "inv_sender", "tok_is").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_il"),
        Json(CreateFactionPayload { name: "InvFac".into(), color_id: 7, x: Some(99), y: Some(7), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'InvFac'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_il"),
            Path(fid),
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

    // 領土を保持した勢力が無人化すると参加申請が削除される（領土があるため勢力自体は存続）
    sqlx::query("UPDATE factions SET territory_count = 1, ever_had_territory = 1 WHERE id = ?")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let req_resp = request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_it"),
        Path(fid),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    // 勢力主の直接脱退は禁止（400）され、勢力解散で参加申請も削除される
    let leave_resp = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_il"),
        Path(fid),
    )
    .await;
    assert_eq!(leave_resp.status(), StatusCode::BAD_REQUEST);

    let dissolve_resp = dissolve_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_il"),
        Path(fid),
    )
    .await;
    assert_eq!(dissolve_resp.status(), StatusCode::OK);

    let req_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(req_cnt, 0, "勢力解散時に参加申請も削除されるべきです");

    // 管理者ユーザー削除でそのユーザーの参加申請も削除されることを確認（別勢力を作成して検証）
    let leader2 = insert_test_user(&state.pool, "inv_leader2", "tok_il2").await;
    let _ = leader2;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_il2"),
            Json(CreateFactionPayload {
                name: "InvFac2".to_string(),
                color_id: 2,
                x: Some(98),
                y: Some(2),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'InvFac2'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)",
    )
    .bind(fid2)
    .bind(applicant2)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.cache_admin_session(
        "adm_del_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_tok"));
    let del_payload = delete_user_payload(&state, applicant2).await;
    let del_resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(applicant2),
        del_payload,
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    let left_req: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE user_id = ?")
            .bind(applicant2)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(left_req, 0, "削除ユーザーが送信した参加申請も削除されるべきです");
    let _ = applicant1;
}

#[tokio::test]
async fn clearing_join_requests_notifies_target_faction_managers() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let mgr = insert_test_user(&state.pool, "mgr_jr", "tok_mgr_jr").await;
    let u_create = insert_test_user(&state.pool, "u_cr_jr", "tok_uc_jr").await;
    let u_join = insert_test_user(&state.pool, "u_jn_jr", "tok_uj_jr").await;
    let u_del = insert_test_user(&state.pool, "u_dl_jr", "tok_ud_jr").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 参加許可制勢力を作成
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mgr_jr"),
            Json(CreateFactionPayload { name: "MgrFac_JR".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'MgrFac_JR'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_mgr_jr"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: Some(1),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 自由参加勢力も1つ作成
    let _l2 = insert_test_user(&state.pool, "l2_jr", "tok_l2_jr").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_l2_jr"),
            Json(CreateFactionPayload { name: "OpenFac_JR".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let open_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'OpenFac_JR'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 3人から MgrFac_JR へ参加申請
    for tok in ["tok_uc_jr", "tok_uj_jr", "tok_ud_jr"] {
        assert_eq!(
            request_join_faction(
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

    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(mgr, "tok_mgr_jr".to_string(), tx);

    // 1) create_faction による申請消滅
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_uc_jr"),
            Json(CreateFactionPayload { name: "NewFac_JR".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let f1 = rx.try_recv().expect("create_faction 時に勢力主へ通知が届くべきです");
    assert_eq!(f1.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev1: serde_json::Value = serde_json::from_slice(&f1[1..]).unwrap();
    assert_eq!(ev1["type"], "faction_join_request_invalidated");
    assert_eq!(ev1["reason"], "joined_other");

    // 2) join_faction による申請失効
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_uj_jr"),
            Path(open_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f2 = rx.try_recv().expect("join_faction 時に勢力主へ通知が届くべきです");
    assert_eq!(f2.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["type"], "faction_join_request_invalidated");
    assert_eq!(ev2["reason"], "joined_other");

    // 3) admin_delete_user による申請消滅
    state.cache_admin_session(
        "adm_jr_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_jr_tok"));
    let del_payload = delete_user_payload(&state, u_del).await;
    assert_eq!(
        admin_delete_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(u_del),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f3 = rx.try_recv().expect("admin_delete_user 時に管理者へ通知が届くべきです");
    assert_eq!(f3.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev3: serde_json::Value = serde_json::from_slice(&f3[1..]).unwrap();
    assert_eq!(ev3["type"], "metadata_resync_required");
    let _ = (u_create, u_join);
}

#[tokio::test]
async fn accept_join_request_stale_cleanup_notifies_other_managers() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader_a = insert_test_user(&state.pool, "st_la", "tok_st_la").await;
    let vice_a = insert_test_user(&state.pool, "st_va", "tok_st_va").await;
    let _leader_b = insert_test_user(&state.pool, "st_lb", "tok_st_lb").await;
    let _applicant = insert_test_user(&state.pool, "st_app", "tok_st_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_st_la"),
        Json(CreateFactionPayload { name: "StA".into(), color_id: 5, x: Some(99), y: Some(5), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    // vice_a を自由参加の状態で StA に参加させて副リーダー登録したあと、参加許可制へ変更
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_st_va"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_a)
        .bind(vice_a)
        .execute(&state.pool)
        .await
        .unwrap();
    update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_st_la"),
        Path(fid_a),
        Json(FactionSettingsPayload {
            expected_join_policy: None,
            allow_auto_paint: Some(false),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: None,
        }),
    )
    .await;

    // 申請者が StA へ参加申請を送信
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_st_app"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 = sqlx::query_scalar("SELECT id FROM faction_join_requests WHERE faction_id = ?")
        .bind(fid_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 申請者が別勢力 StB に先に参加（DB上は古い申請がまだ残っている状態を再現）
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_st_lb"),
        Json(CreateFactionPayload { name: "StB".into(), color_id: 6, x: Some(99), y: Some(6), expected_ap_cost: None }),
    )
    .await;
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let app_uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'st_app'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
        .bind(fid_b)
        .bind(app_uid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, ?)",
    )
    .bind(fid_b)
    .bind(app_uid)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_vice, mut rx_vice) = tokio::sync::mpsc::channel::<Bytes>(8);
    state.register_ws_user_sender(vice_a, "tok_st_va".into(), tx_vice);

    // リーダーA が承認しようとすると 409 Conflict になり、副リーダーAへ同期イベントが届く
    let resp = accept_join_request(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_st_la"),
        Path((fid_a, req_id)),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let stale_frame = rx_vice
        .try_recv()
        .expect("古い参加申請クリーンアップ時に他の管理権限者へ同期通知を送るべきです");
    assert_eq!(stale_frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let stale_ev: serde_json::Value = serde_json::from_slice(&stale_frame[1..]).unwrap();
    assert_eq!(stale_ev["type"], "metadata_resync_required");
}

#[tokio::test]
async fn accept_join_request_notifies_other_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "leader_aj", "tok_leader_aj").await;
    let peer = insert_test_user(&state.pool, "peer_aj", "tok_peer_aj").await;
    let applicant = insert_test_user(&state.pool, "app_aj", "tok_app_aj").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_aj"),
            Json(CreateFactionPayload { name: "許可制勢力AJ".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '許可制勢力AJ'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_peer_aj"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_aj"),
            Path(fid),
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

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_app_aj"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 =
        sqlx::query_scalar("SELECT id FROM faction_join_requests WHERE faction_id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    // 通知更新に失敗した場合は申請も所属も変更しない。
    sqlx::query("CREATE TRIGGER fail_read BEFORE UPDATE OF is_read ON user_notifications
        BEGIN SELECT RAISE(ABORT, 'read failed'); END")
        .execute(&state.pool).await.unwrap();
    let failed = accept_join_request(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_leader_aj"), Path((fid, req_id)),
    ).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("DROP TRIGGER fail_read").execute(&state.pool).await.unwrap();
    // 同じ申請を再度承認できること。

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_p, mut rx_p) = tokio::sync::mpsc::channel(16);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_leader_aj".to_string(), tx_l);
    state.register_ws_user_sender(peer, "tok_peer_aj".to_string(), tx_p);
    state.register_ws_user_sender(applicant, "tok_app_aj".to_string(), tx_a);

    assert_eq!(
        accept_join_request(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_aj"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 承認者 leader は faction_join_request_resolved のみ受け取り、faction_member_joined は受け取らない
    let f_l = rx_l.try_recv().unwrap();
    let ev_l: serde_json::Value = serde_json::from_slice(&f_l[1..]).unwrap();
    assert_eq!(ev_l["type"], "faction_join_request_resolved");
    assert!(rx_l.try_recv().is_err());

    // 管理権限のない一般メンバー peer は faction_join_request_resolved を受け取らず、faction_member_joined のみ受け取る
    let f_p = rx_p.try_recv().expect("既存メンバーへ参加通知が届くべきです");
    let ev_p: serde_json::Value = serde_json::from_slice(&f_p[1..]).unwrap();
    assert_eq!(ev_p["type"], "faction_member_joined");
    assert_eq!(ev_p["user_id"], applicant);
    assert_eq!(ev_p["username"], "app_aj");
    assert!(rx_p.try_recv().is_err(), "一般メンバーに承認結果イベントは送られないべきです");

    // 申請者 applicant は faction_join_request_resolved のみ受け取る
    let f_a = rx_a.try_recv().unwrap();
    let ev_a: serde_json::Value = serde_json::from_slice(&f_a[1..]).unwrap();
    assert_eq!(ev_a["type"], "faction_join_request_resolved");
    assert!(rx_a.try_recv().is_err());
}

#[tokio::test]
async fn reject_join_request_notifies_only_managers_and_applicant() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "leader_rj", "tok_leader_rj").await;
    let peer = insert_test_user(&state.pool, "peer_rj", "tok_peer_rj").await;
    let applicant = insert_test_user(&state.pool, "app_rj", "tok_app_rj").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_leader_rj"),
        Json(CreateFactionPayload { name: "拒否検証藩".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '拒否検証藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_peer_rj"),
        Path(fid),
    )
    .await;
    update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_leader_rj"),
        Path(fid),
        Json(FactionSettingsPayload {
            expected_join_policy: None,
            allow_auto_paint: Some(false),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: None,
        }),
    )
    .await;
    request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_app_rj"),
        Path(fid),
    )
    .await;
    let req_id: i64 =
        sqlx::query_scalar("SELECT id FROM faction_join_requests WHERE faction_id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(16);
    let (tx_p, mut rx_p) = tokio::sync::mpsc::channel(16);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(leader, "tok_leader_rj".to_string(), tx_l);
    state.register_ws_user_sender(peer, "tok_peer_rj".to_string(), tx_p);
    state.register_ws_user_sender(applicant, "tok_app_rj".to_string(), tx_a);

    assert_eq!(
        reject_join_request(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_rj"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let ev_l: serde_json::Value = serde_json::from_slice(&rx_l.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_l["type"], "faction_join_request_resolved");
    assert_eq!(ev_l["accepted"], false);
    let ev_a: serde_json::Value = serde_json::from_slice(&rx_a.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_a["type"], "faction_join_request_resolved");
    assert_eq!(ev_a["accepted"], false);
    assert!(rx_p.try_recv().is_err(), "一般メンバーに拒否通知は届かないべきです");
}

#[tokio::test]
async fn join_request_and_reject_logs_visible_to_applicant_and_managers_only() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "jr_leader", "tok_jr_leader").await;
    let _member = insert_test_user(&state.pool, "jr_member", "tok_jr_member").await;
    let applicant = insert_test_user(&state.pool, "jr_applicant", "tok_jr_app").await;
    let _outsider = insert_test_user(&state.pool, "jr_outsider", "tok_jr_out").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_jr_leader"),
        Json(CreateFactionPayload { name: "申請国".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '申請国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    // 一般メンバーを加入させてから参加許可制に変更
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_jr_member"),
        Path(fid),
    )
    .await;
    update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_jr_leader"),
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
    .await;

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jr_app"),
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
            auth_headers("tok_jr_leader"),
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

    // 申請者本人（無所属）は scope=mine で自分の参加申請ログを閲覧できる（拒否操作ログは不可）
    let app_mine = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jr_app"),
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
    let app_summaries: Vec<String> = app_mine["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(app_summaries.iter().any(|s| s.contains("参加申請")));
    assert!(!app_summaries.iter().any(|s| s.contains("参加申請を却下")));

    // リーダー（管理権限あり）は申請・拒否ログの両方を閲覧できる
    let leader_fac = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jr_leader"),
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
    let leader_summaries: Vec<String> = leader_fac["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(leader_summaries.iter().any(|s| s.contains("参加申請")));
    assert!(leader_summaries.iter().any(|s| s.contains("参加申請を却下")));

    // 自勢力の管理権限なし一般メンバーには申請・拒否ログは見えない
    let member_fac = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jr_member"),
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
    let member_summaries: Vec<String> = member_fac["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(!member_summaries.iter().any(|s| s.contains("参加申請")));

    // 他人・未ログインにも見えない
    let out_all = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jr_out"),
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
    assert!(!out_all["logs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("参加申請")));

    // 管理者監査ログ visibility=faction では管理権限限定ログも取得できる
    state.cache_admin_session("adm_jr_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_jr_tok"));
    let adm_priv = parse(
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
                visibility: Some("faction".into()),
                season_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let adm_summaries: Vec<String> = adm_priv["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(adm_summaries.iter().any(|s| s.contains("参加申請")));
    assert!(adm_summaries.iter().any(|s| s.contains("参加申請を却下")));
}

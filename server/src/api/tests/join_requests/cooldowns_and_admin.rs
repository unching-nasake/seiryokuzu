use super::*;

#[tokio::test]
async fn faction_create_and_join_request_tick_cooldowns_respect_rules_and_tick_decay() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let addr_for = |last: u8| -> SocketAddr {
        format!("10.30.0.{}:12345", last).parse().unwrap()
    };
    let u_founder = insert_test_user(&state.pool, "tc_founder", "tok_tc_f").await;
    let _u_a = insert_test_user(&state.pool, "tc_la", "tok_tc_la").await;
    let _u_b = insert_test_user(&state.pool, "tc_lb", "tok_tc_lb").await;
    let u_app = insert_test_user(&state.pool, "tc_app", "tok_tc_app").await;

    // デフォルト設定は勢力設立が 20 Tick
    let default_rules = state.current_game_rules();
    assert_eq!(default_rules.faction_create_cooldown_ticks, 20);

    // 1) デフォルト20 Tickの勢力設立インターバル検証
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Json(CreateFactionPayload {
                name: "設立テスト1".into(),
                color_id: 1,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_1: i64 =
        sqlx::query_scalar("SELECT id FROM factions WHERE name = '設立テスト1'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let rem_create: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u_founder)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_create, 20);

    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Path(fid_1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let resp_blocked = create_faction(
        ConnectInfo(addr_for(3)),
        State(state.clone()),
        auth_headers("tok_tc_f"),
        Json(CreateFactionPayload {
            name: "設立テスト2".into(),
            color_id: 2,
            x: Some(12),
            y: Some(12),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(resp_blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    let err_msg = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(resp_blocked.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(err_msg.contains("20 Tick"), "残りTickメッセージ検証: {}", err_msg);

    // 19 Tick 進めると残り 1 Tick でまだ 429、20 Tick 目で解除される
    for _ in 0..19 {
        state.execute_hourly_tick(true).await.unwrap();
    }
    let rem_after_9: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u_founder)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_after_9, 1);
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Json(CreateFactionPayload {
                name: "設立テスト2".into(),
                color_id: 2,
                x: Some(12),
                y: Some(12),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    state.execute_hourly_tick(true).await.unwrap();
    let cnt_after_20: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u_founder)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cnt_after_20, 0);

    // 2) ルール変更（設立=2 Tick, 参加申請=2 Tick）と 0 Tick 無効化の検証
    let mut custom_rules = default_rules;
    custom_rules.faction_create_cooldown_ticks = 0;
    apply_rules_config_change_at(&state, custom_rules, Utc::now())
        .await
        .unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Json(CreateFactionPayload {
                name: "設立ゼロ確認".into(),
                color_id: 3,
                x: Some(14),
                y: Some(14),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_zero: i64 =
        sqlx::query_scalar("SELECT id FROM factions WHERE name = '設立ゼロ確認'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let cnt_zero: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u_founder)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cnt_zero, 0, "設定0Tick時はクールダウンレコードを作成しないべきです");
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Path(fid_zero),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(7)),
            State(state.clone()),
            auth_headers("tok_tc_f"),
            Json(CreateFactionPayload {
                name: "設立ゼロ連続".into(),
                color_id: 4,
                x: Some(16),
                y: Some(16),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );

    // 3) 同一勢力への参加申請インターバル（2 Tick）: 取り下げ後も維持、別勢力申請は通る、2 Tick で解除
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(8)),
            State(state.clone()),
            auth_headers("tok_tc_la"),
            Json(CreateFactionPayload {
                name: "申請先A".into(),
                color_id: 5,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(9)),
            State(state.clone()),
            auth_headers("tok_tc_lb"),
            Json(CreateFactionPayload {
                name: "申請先B".into(),
                color_id: 6,
                x: Some(22),
                y: Some(22),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '申請先A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '申請先B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    for (idx, (&fid, tok)) in [(&fid_a, "tok_tc_la"), (&fid_b, "tok_tc_lb")]
        .iter()
        .enumerate()
    {
        assert_eq!(
            update_faction_settings(
                ConnectInfo(addr_for(10 + idx as u8)),
                State(state.clone()),
                auth_headers(tok),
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
    }

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let rid: i64 = sqlx::query_scalar("SELECT id FROM faction_join_requests WHERE user_id = ?")
        .bind(u_app).fetch_one(&state.pool).await.unwrap();
    let confirmed = |user: i64, request: i64| {
        let mut h = auth_headers("tok_tc_app");
        h.insert("x-logout-id", hash_session_token("logout:tok_tc_app").parse().unwrap());
        h.insert("x-expected-user-id", user.to_string().parse().unwrap());
        h.insert("x-expected-faction-id", "0".parse().unwrap());
        h.insert("x-expected-request-id", request.to_string().parse().unwrap());
        h
    };
    for h in [confirmed(u_app, rid + 1), confirmed(u_app + 1, rid)] {
        assert_eq!(cancel_join_request(ConnectInfo(addr_for(13)), State(state.clone()), h, Path(fid_a))
            .await.status(), StatusCode::CONFLICT);
    }
    assert_eq!(
        cancel_join_request(
            ConnectInfo(addr_for(13)),
            State(state.clone()),
            confirmed(u_app, rid),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 取り下げ直後、同一勢力 A への再申請は 429 だが、別勢力 B への申請は 200
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(14)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(15)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        cancel_join_request(
            ConnectInfo(addr_for(16)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1 Tick 進めても60分禁止（expires_at_unix）は解除されず、A はまだ 429
    let before_exp: i64 = sqlx::query_scalar(
        "SELECT expires_at_unix FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(u_app)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let now_unix = Utc::now().timestamp();
    assert!(
        before_exp >= now_unix + crate::board::JOIN_REQUEST_COOLDOWN_SECS - 10
            && before_exp <= now_unix + crate::board::JOIN_REQUEST_COOLDOWN_SECS + 10
    );
    state.execute_hourly_tick(true).await.unwrap();
    let after_tick_exp: i64 = sqlx::query_scalar(
        "SELECT expires_at_unix FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(u_app)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(after_tick_exp, before_exp);
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(17)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    // 60分経過（expires_at_unix <= now）で A へ再申請可能になること
    sqlx::query(
        "UPDATE faction_join_request_cooldowns SET expires_at_unix = ? WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(Utc::now().timestamp() - 1)
    .bind(fid_a)
    .bind(u_app)
    .execute(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(18)),
            State(state.clone()),
            auth_headers("tok_tc_app"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 期限切れレコードは Tick 実行時の定期掃除で削除されること
    sqlx::query(
        "UPDATE faction_join_request_cooldowns SET expires_at_unix = ? WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(Utc::now().timestamp() - 1)
    .bind(fid_a)
    .bind(u_app)
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let expired_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(u_app)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(expired_cnt, 0);
}

#[tokio::test]
async fn join_request_single_cap_cancel_and_joined_other_notifications_and_409_errors() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let addr_for = |last: u8| -> SocketAddr {
        format!("10.31.0.{}:12345", last).parse().unwrap()
    };
    let u_lead_a = insert_test_user(&state.pool, "jr_lead_a", "tok_jr_la").await;
    let u_vice_a = insert_test_user(&state.pool, "jr_vice_a", "tok_jr_va").await;
    let u_mgr_a = insert_test_user(&state.pool, "jr_mgr_a", "tok_jr_ma").await;
    let _u_lead_b = insert_test_user(&state.pool, "jr_lead_b", "tok_jr_lb").await;
    let _u_lead_c = insert_test_user(&state.pool, "jr_lead_c", "tok_jr_lc").await;
    let u_app = insert_test_user(&state.pool, "jr_app", "tok_jr_app2").await;

    // 勢力 A(許可制), B(許可制), C(自由参加) を作成
    for (idx, (tok, name, col, x)) in [
        ("tok_jr_la", "通知国A", 1, 10),
        ("tok_jr_lb", "許可国B", 2, 20),
        ("tok_jr_lc", "自由国C", 3, 30),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            create_faction(
                ConnectInfo(addr_for(1 + idx as u8)),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: (*name).into(),
                    color_id: *col,
                    x: Some(*x),
                    y: Some(10),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '通知国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '許可国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '自由国C'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A に副主と一般管理メンバーを加入させ権限付与
    for (idx, (tok, uid_m, is_vice)) in [
        ("tok_jr_va", u_vice_a, 1i64),
        ("tok_jr_ma", u_mgr_a, 0i64),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            join_faction(
                ConnectInfo(addr_for(10 + idx as u8)),
                State(state.clone()),
                auth_headers(tok),
                Path(fid_a),
            )
            .await
            .status(),
            StatusCode::OK
        );
        sqlx::query(
            "UPDATE faction_members SET is_vice_leader = ? WHERE faction_id = ? AND user_id = ?",
        )
        .bind(*is_vice)
        .bind(fid_a)
        .bind(*uid_m)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // A と B を参加許可制に変更
    for (idx, (fid, tok)) in [(fid_a, "tok_jr_la"), (fid_b, "tok_jr_lb")]
        .iter()
        .enumerate()
    {
        assert_eq!(
            update_faction_settings(
                ConnectInfo(addr_for(15 + idx as u8)),
                State(state.clone()),
                auth_headers(tok),
                Path(*fid),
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
    }

    // WS チャネル登録（主・副主・一般管理権限者）
    let (tx_lead, mut rx_lead) = tokio::sync::mpsc::channel(16);
    let (tx_vice, mut rx_vice) = tokio::sync::mpsc::channel(16);
    let (tx_mgr, mut rx_mgr) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_lead_a, "tok_jr_la".to_string(), tx_lead);
    state.register_ws_user_sender(u_vice_a, "tok_jr_va".to_string(), tx_vice);
    state.register_ws_user_sender(u_mgr_a, "tok_jr_ma".to_string(), tx_mgr);

    // 1) A へ申請 → 同時に B へ申請しようとすると 400（1件制限）
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(20)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let dup_resp = request_join_faction(
        ConnectInfo(addr_for(21)),
        State(state.clone()),
        auth_headers("tok_jr_app2"),
        Path(fid_b),
    )
    .await;
    assert_eq!(dup_resp.status(), StatusCode::BAD_REQUEST);

    // 申請取り下げと取り下げ後承認・拒否の 409 専用エラー検証（B に対して実施するため一旦 A を取り下げ）
    let req_a1: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(u_app)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        cancel_join_request(
            ConnectInfo(addr_for(22)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let acc_cancelled = accept_join_request(
        ConnectInfo(addr_for(23)),
        State(state.clone()),
        auth_headers("tok_jr_la"),
        Path((fid_a, req_a1)),
    )
    .await;
    let acc_c_err = assert_invalidated_request(acc_cancelled).await;
    assert!(acc_c_err.contains("取り下げた"), "取り下げ承認エラー: {}", acc_c_err);

    let rej_cancelled = reject_join_request(
        ConnectInfo(addr_for(24)),
        State(state.clone()),
        auth_headers("tok_jr_la"),
        Path((fid_a, req_a1)),
    )
    .await;
    assert_invalidated_request(rej_cancelled).await;

    // 2) 60分禁止の経過後に再び A へ申請し、承認前に自由参加勢力 C へ参加する
    sqlx::query(
        "UPDATE faction_join_request_cooldowns SET expires_at_unix = ? WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(Utc::now().timestamp() - 1)
    .bind(fid_a)
    .bind(u_app)
    .execute(&state.pool)
    .await
    .unwrap();
    while rx_lead.try_recv().is_ok() {}
    while rx_vice.try_recv().is_ok() {}
    while rx_mgr.try_recv().is_ok() {}

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(25)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_a2: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ? AND invalidated_reason IS NULL",
    )
    .bind(fid_a)
    .bind(u_app)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // WS キューを空にしてから C へ直接参加
    while rx_lead.try_recv().is_ok() {}
    while rx_vice.try_recv().is_ok() {}
    while rx_mgr.try_recv().is_ok() {}

    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(26)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_c),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 主・副主には faction_join_request_invalidated (joined_other, 自由国C) が届く
    let drain_events = |rx: &mut tokio::sync::mpsc::Receiver<axum::body::Bytes>| {
        let mut out = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                    out.push(v);
                }
            }
        }
        out
    };
    let lead_evs = drain_events(&mut rx_lead);
    let vice_evs = drain_events(&mut rx_vice);
    let mgr_evs = drain_events(&mut rx_mgr);
    assert!(lead_evs.iter().any(|ev| {
        ev["type"] == "faction_join_request_invalidated"
            && ev["reason"] == "joined_other"
            && ev["joined_faction_name"] == "自由国C"
            && ev["user_id"] == u_app
    }));
    assert!(vice_evs.iter().any(|ev| {
        ev["type"] == "faction_join_request_invalidated"
            && ev["reason"] == "joined_other"
            && ev["joined_faction_name"] == "自由国C"
            && ev["user_id"] == u_app
    }));
    // 一般メンバーには無効化通知イベントも再同期イベントも届かない
    assert!(
        !mgr_evs.iter().any(|ev| {
            ev["type"] == "faction_join_request_invalidated"
                || ev["type"] == "metadata_resync_required"
        })
    );

    // 永続通知も主・副主には「参加申請無効」が保存され、一般管理メンバーには保存されない（かつ元の要対応通知は既読化済み）
    let (lead_notifs, _) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead_a, 20)
            .await
            .unwrap();
    let (vice_notifs, _) =
        crate::db::list_user_notifications(&state.pool, 1, u_vice_a, 20)
            .await
            .unwrap();
    let (mgr_notifs, _) =
        crate::db::list_user_notifications(&state.pool, 1, u_mgr_a, 20)
            .await
            .unwrap();
    assert!(lead_notifs.iter().any(|n| n.title == "参加申請無効" && n.message.contains("自由国C")));
    assert!(vice_notifs.iter().any(|n| n.title == "参加申請無効" && n.message.contains("自由国C")));
    assert!(!mgr_notifs.iter().any(|n| n.title == "参加申請無効"));
    assert!(
        mgr_notifs
            .iter()
            .filter(|n| n.action_kind.as_deref() == Some("join_request"))
            .all(|n| n.read)
    );

    // getMe 上の incoming_join_requests からは消えていること
    let me_lead_resp = get_me(
        ConnectInfo(addr_for(27)),
        State(state.clone()),
        auth_headers("tok_jr_la"),
    )
    .await;
    let me_lead_json = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(me_lead_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        me_lead_json["incoming_join_requests"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 同期前を想定して旧 req_a2 で承認／拒否を押すと、どちらも 409 Conflict で「自由国C」入りのエラーになる
    let acc_other = accept_join_request(
        ConnectInfo(addr_for(28)),
        State(state.clone()),
        auth_headers("tok_jr_la"),
        Path((fid_a, req_a2)),
    )
    .await;
    let acc_o_err = assert_invalidated_request(acc_other).await;
    assert!(
        acc_o_err.contains("自由国C") && acc_o_err.contains("承認できません"),
        "別勢力参加後の承認エラー: {}",
        acc_o_err
    );

    let rej_other = reject_join_request(
        ConnectInfo(addr_for(29)),
        State(state.clone()),
        auth_headers("tok_jr_va"),
        Path((fid_a, req_a2)),
    )
    .await;
    let rej_o_err = assert_invalidated_request(rej_other).await;
    assert!(
        rej_o_err.contains("自由国C") && rej_o_err.contains("拒否できません"),
        "別勢力参加後の拒否エラー: {}",
        rej_o_err
    );

    // その後 C を脱退し、A のクールダウン経過後は古い失効レコードがあっても問題なく再申請できる
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(30)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_c),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query(
        "UPDATE faction_join_request_cooldowns SET expires_at_unix = ? WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(Utc::now().timestamp() - 1)
    .bind(fid_a)
    .bind(u_app)
    .execute(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(31)),
            State(state.clone()),
            auth_headers("tok_jr_app2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn accept_join_request_clears_cooldown_so_reapply_after_leave_succeeds() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "acc_cd_l", "tok_acc_cd_l").await;
    let applicant = insert_test_user(&state.pool, "acc_cd_a", "tok_acc_cd_a").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.33.0.{}:12345", last).parse().unwrap()
    };

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_acc_cd_l"),
            Json(CreateFactionPayload {
                name: "承認解除国".into(),
                color_id: 11,
                x: Some(12),
                y: Some(12),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '承認解除国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_acc_cd_l"),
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
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_acc_cd_a"),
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
        accept_join_request(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_acc_cd_l"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let cd_after_accept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(applicant)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cd_after_accept, 0, "承認加入時に申請クールダウンが削除されるべきです");

    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_acc_cd_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_acc_cd_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn cancel_join_request_marks_demoted_manager_notification_read() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "dem_lead", "tok_dem_l").await;
    let mgr = insert_test_user(&state.pool, "dem_mgr", "tok_dem_m").await;
    let _app = insert_test_user(&state.pool, "dem_app", "tok_dem_a").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.36.0.{}:12345", last).parse().unwrap()
    };

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_dem_l"),
            Json(CreateFactionPayload {
                name: "既読テスト国".into(),
                color_id: 14,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '既読テスト国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_dem_m"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_dem_l"),
            Path((fid, mgr)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_dem_l"),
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

    // 申請送信 -> mgr にも未読 join_request 通知が作成される
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_dem_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (before_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, mgr, 20)
        .await
        .unwrap();
    assert!(
        before_notifs
            .iter()
            .any(|n| n.action_kind.as_deref() == Some("join_request") && !n.read),
        "権限保持中に未読参加申請通知があるべきです"
    );

    // mgr の管理権限を剥奪してから申請者が取り下げ
    state.faction_perm_cooldown.clear();
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_dem_l"),
            Path((fid, mgr)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        cancel_join_request(
            ConnectInfo(addr_for(7)),
            State(state.clone()),
            auth_headers("tok_dem_a"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let (after_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, mgr, 20)
        .await
        .unwrap();
    assert!(
        after_notifs
            .iter()
            .filter(|n| n.action_kind.as_deref() == Some("join_request"))
            .all(|n| n.read),
        "権限剥奪済み元管理者の未読通知も既読化されるべきです: {:?}",
        after_notifs
    );
}

#[tokio::test]
async fn get_me_reports_faction_create_and_join_request_cooldowns() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "me_cd_l", "tok_me_cd_l").await;
    let user = insert_test_user(&state.pool, "me_cd_u", "tok_me_cd_u").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.37.0.{}:12345", last).parse().unwrap()
    };

    let fetch_me = |ip_last: u8, tok: &'static str| {
        let state = state.clone();
        async move {
            let resp = get_me(
                ConnectInfo(addr_for(ip_last)),
                State(state),
                auth_headers(tok),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            serde_json::from_slice::<serde_json::Value>(
                &axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap()
        }
    };

    let me0 = fetch_me(1, "tok_me_cd_u").await;
    assert_eq!(me0["faction_create_cooldown_ticks"], 0);
    assert_eq!(me0["join_request_cooldowns"], serde_json::json!({}));

    // 許可制勢力 L を作成
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_me_cd_l"),
            Json(CreateFactionPayload {
                name: "申請先L".into(),
                color_id: 21,
                x: Some(30),
                y: Some(30),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_l: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '申請先L'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_me_cd_l"),
            Path(fid_l),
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

    // user が勢力 U を設立 -> 解散しても faction_create_cooldown_ticks == 20 が返る
    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_me_cd_u"),
            Json(CreateFactionPayload {
                name: "設立U".into(),
                color_id: 22,
                x: Some(32),
                y: Some(32),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_u: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '設立U'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_me_cd_u"),
            Path(fid_u),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 勢力 L へ参加申請
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(6)),
            State(state.clone()),
            auth_headers("tok_me_cd_u"),
            Path(fid_l),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let fid_l_key = fid_l.to_string();
    let me1 = fetch_me(7, "tok_me_cd_u").await;
    assert_eq!(me1["faction_create_cooldown_ticks"], 20);
    let join_exp = me1["join_request_cooldowns"][&fid_l_key]
        .as_i64()
        .expect("expires_at_unix が数値で返ること");
    let now_unix = Utc::now().timestamp();
    assert!(
        join_exp >= now_unix + crate::board::JOIN_REQUEST_COOLDOWN_SECS - 10
            && join_exp <= now_unix + crate::board::JOIN_REQUEST_COOLDOWN_SECS + 10
    );

    // 1 Tick 進行で設立インターバルのみ 19 に減少し、参加申請禁止期限は変化しない
    state.execute_hourly_tick(true).await.unwrap();
    let me2 = fetch_me(8, "tok_me_cd_u").await;
    assert_eq!(me2["faction_create_cooldown_ticks"], 19);
    assert_eq!(me2["join_request_cooldowns"][&fid_l_key], join_exp);

    // ルール変更で設立上限を 4 に短縮 -> 設立のみ 4 にクランプ、参加申請禁止期限は維持
    let mut short_rules = state.current_game_rules();
    short_rules.faction_create_cooldown_ticks = 4;
    apply_rules_config_change_at(&state, short_rules, Utc::now())
        .await
        .unwrap();
    let me3 = fetch_me(9, "tok_me_cd_u").await;
    assert_eq!(me3["faction_create_cooldown_ticks"], 4);
    assert_eq!(me3["join_request_cooldowns"][&fid_l_key], join_exp);

    // 承認加入 -> join_request_cooldowns がクリアされる
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid_l)
    .bind(user)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_me_cd_l"),
            Path((fid_l, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let me4 = fetch_me(11, "tok_me_cd_u").await;
    assert_eq!(me4["faction_create_cooldown_ticks"], 4);
    assert_eq!(me4["join_request_cooldowns"], serde_json::json!({}));

    // 設立インターバルを 0 に変更 -> faction_create_cooldown_ticks == 0
    let mut zero_rules = short_rules;
    zero_rules.faction_create_cooldown_ticks = 0;
    apply_rules_config_change_at(&state, zero_rules, Utc::now())
        .await
        .unwrap();
    let me5 = fetch_me(12, "tok_me_cd_u").await;
    assert_eq!(me5["faction_create_cooldown_ticks"], 0);
}

#[tokio::test]
async fn admin_merge_user_cleans_up_source_join_requests_and_notifies_managers() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mgr = insert_test_user(&state.pool, "mgr_merge", "tok_mm_mgr").await;
    let target = insert_test_user(&state.pool, "orig_bob", "tok_mm_t").await;
    let source = insert_test_user(&state.pool, "new_bob", "tok_mm_s").await;

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_mm_mgr"),
        Json(CreateFactionPayload {
            name: "申請管理国".into(),
            color_id: 4,
            x: Some(30),
            y: Some(30),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(mgr)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET join_policy = 1 WHERE id = ?")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let req_resp = request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_mm_s"),
        Path(fid),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    let unread_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind = 'join_request' AND action_target_id = ? AND is_read = 0",
    )
    .bind(mgr)
    .bind(source)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_before, 1);

    let (tx_mgr, mut rx_mgr) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(mgr, "tok_mm_mgr".into(), tx_mgr);

    state.cache_admin_session(
        "adm_merge_jr".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_jr"));

    let merge_payload = merge_user_payload(&state, target, source).await;
    let resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        merge_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let jr_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE user_id = ?")
            .bind(source)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(jr_cnt, 0);

    let unread_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind = 'join_request' AND action_target_id = ? AND is_read = 0",
    )
    .bind(mgr)
    .bind(source)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_after, 0);

    let ev_bytes = rx_mgr
        .try_recv()
        .expect("申請先勢力の管理者へメタデータ再同期通知が届くべきです");
    let ev: serde_json::Value = serde_json::from_slice(&ev_bytes[1..]).unwrap();
    assert_eq!(ev["type"], "metadata_resync_required");
}

#[tokio::test]
async fn admin_merge_user_marks_join_request_notifications_read_even_when_manager_demoted() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mgr = insert_test_user(&state.pool, "mgr_demote", "tok_md_mgr").await;
    let vice = insert_test_user(&state.pool, "vice_demote", "tok_md_vice").await;
    let target = insert_test_user(&state.pool, "orig_demote", "tok_md_tgt").await;
    let source = insert_test_user(&state.pool, "new_demote", "tok_md_src").await;

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_md_mgr"),
        Json(CreateFactionPayload {
            name: "通知整合国".into(),
            color_id: 6,
            x: Some(50),
            y: Some(50),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(mgr)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let join_resp = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_md_vice"),
        Path(fid),
    )
    .await;
    assert_eq!(join_resp.status(), StatusCode::OK);
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET join_policy = 1 WHERE id = ?")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let req_resp = request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_md_src"),
        Path(fid),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    // 申請コミット時点で即座に管理者双方の未読通知が永続化されていること
    let unread_both: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE action_kind = 'join_request' AND action_target_id = ? AND is_read = 0",
    )
    .bind(source)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_both, 2);

    // 副主を降格し、さらに申請行が失効・削除された状況（affected_users が空）でも通知が残留しないことを検証
    sqlx::query("UPDATE faction_members SET is_vice_leader = 0 WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM faction_join_requests WHERE user_id = ?")
        .bind(source)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_merge_demote".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_demote"));

    let merge_payload = merge_user_payload(&state, target, source).await;
    let merge_resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        merge_payload,
    )
    .await;
    assert_eq!(merge_resp.status(), StatusCode::OK);

    let unread_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE action_kind = 'join_request' AND action_target_id = ? AND is_read = 0",
    )
    .bind(source)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_after, 0);
}

#[tokio::test]
async fn update_faction_settings_partial_color_change_preserves_approval_policy_and_requests() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "partial_leader", "tok_pl").await;
    let applicant = insert_test_user(&state.pool, "partial_app", "tok_pa").await;
    let addr_l: SocketAddr = "198.51.100.31:12345".parse().unwrap();
    let addr_a: SocketAddr = "198.51.100.32:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pl"),
            Json(CreateFactionPayload {
                name: "部分更新勢力".into(),
                color_id: 3,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 承認制かつ自動塗りOFFへ設定
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pl"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(false),
                join_policy: Some(JOIN_POLICY_APPROVAL),
                ..Default::default()
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.faction_settings_cooldown.clear();

    // 申請を作成
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_pa"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 代表色のみを送信した場合、承認制・自動塗りOFF・保留中申請がそのまま維持されること
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pl"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                color_id: Some(7),
                ..Default::default()
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (allow_ap, policy, cid): (i64, i64, i64) = sqlx::query_as(
        "SELECT allow_auto_paint, join_policy, color_id FROM factions WHERE id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((allow_ap, policy, cid), (0, JOIN_POLICY_APPROVAL, 7));

    let pending_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ? AND user_id = ? AND invalidated_reason IS NULL",
    )
    .bind(fid)
    .bind(applicant)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pending_cnt, 1);

    // 承認制から自由参加へ明示的に変更した場合は保留中申請が整理され、他項目は維持されること
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pl"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                join_policy: Some(JOIN_POLICY_OPEN),
                ..Default::default()
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (allow_ap2, policy2, cid2): (i64, i64, i64) = sqlx::query_as(
        "SELECT allow_auto_paint, join_policy, color_id FROM factions WHERE id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((allow_ap2, policy2, cid2), (0, JOIN_POLICY_OPEN, 7));
    let remaining_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_cnt, 0);
}

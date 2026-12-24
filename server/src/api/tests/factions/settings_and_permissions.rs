use super::*;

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
            expected_join_policy: None,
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
            expected_join_policy: None,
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
                expected_join_policy: None,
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
            expected_join_policy: None,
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
            expected_join_policy: None,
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
                expected_join_policy: None,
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
            expected_join_policy: None,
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
            expected_join_policy: None,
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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
    state.faction_settings_cooldown.clear();
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_v"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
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
            ConnectInfo("127.0.0.2:12345".parse().unwrap()),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: Some(0),
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(2),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = ?")
        .bind(fid).fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(crate::db::list_user_notifications(&state.pool, 1, leader, 60).await.unwrap().1, unread_before);
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_jpc_l"),
            Path(fid),
            Json(FactionSettingsPayload {
                expected_join_policy: Some(1),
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
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = ? AND summary LIKE '%参加方針「参加禁止」%'",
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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

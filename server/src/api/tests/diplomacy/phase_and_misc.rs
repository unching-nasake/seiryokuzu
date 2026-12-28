use super::*;

#[tokio::test]
async fn preparation_phase_blocks_all_faction_and_diplomacy_mutations() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "prep_l1", "tok_prep_l1").await;
    let _l2 = insert_test_user(&state.pool, "prep_l2", "tok_prep_l2").await;
    let m1 = insert_test_user(&state.pool, "prep_m1", "tok_prep_m1").await;
    let solo = insert_test_user(&state.pool, "prep_solo", "tok_prep_solo").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_prep_l1"),
        Json(CreateFactionPayload { name: "準備制限国A".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        auth_headers("tok_prep_l2"),
        Json(CreateFactionPayload { name: "準備制限国B".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '準備制限国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '準備制限国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr_for(3)),
        State(state.clone()),
        auth_headers("tok_prep_m1"),
        Path(fid_a),
    )
    .await;

    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(fid_a)
        .bind(solo)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(solo)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fid_a.min(fid_b))
    .bind(fid_a.max(fid_b))
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at) VALUES (1, ?, ?, ?, ?)",
    )
    .bind(fid_b)
    .bind(fid_a)
    .bind(_l2)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let prop_id: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_b)
    .bind(fid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 準備フェーズへ移行すると、全勢力・外交操作が 403 Forbidden になること
    *state.phase_override.write() = Some(SeasonPhase::Preparation);

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Json(CreateFactionPayload { name: "準備作成不可国".into(), color_id: 9, x: Some(99), y: Some(9), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(11)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr_for(13)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, req_id)),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        reject_join_request(
            ConnectInfo(addr_for(14)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, req_id)),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(15)),
            State(state.clone()),
            auth_headers("tok_prep_m1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(16)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(fid_a),
            kick_payload(&state.pool, fid_a, m1).await,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(17)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(19)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(fid_a),
            Json(FactionSettingsPayload {
                expected_join_policy: None,
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(addr_for(20)),
            State(state.clone()),
            auth_headers("tok_prep_m1"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: None,
                target_layers: None,
                targets: None,
                strategy: None,
                strategy_faction_id: None,
                expected_faction_id: Some(1),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(21)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Json(CeasefireProposePayload {
                expected_war: Some((None, now.clone())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(22)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(prop_id),
            Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn dissolve_faction_clears_board_chunks_diplomacy_and_notifies_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_leader = insert_test_user(&state.pool, "ds_leader", "tok_ds_leader").await;
    let u_member = insert_test_user(&state.pool, "ds_member", "tok_ds_member").await;
    let u_enemy = insert_test_user(&state.pool, "ds_enemy", "tok_ds_enemy").await;
    let u_other = insert_test_user(&state.pool, "ds_other", "tok_ds_other").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_leader"),
            Json(CreateFactionPayload {
                name: "解散テスト藩".into(),
                color_id: 33,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '解散テスト藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_member"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_enemy"),
            Json(CreateFactionPayload {
                name: "交戦相手藩".into(),
                color_id: 34,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_enemy: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '交戦相手藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 領土・旧中核・戦争状態を設定する
    {
        let mut b = state.board.write();
        let idx2 = b.idx(11, 10);
        b.cells[idx2].faction_id = fid as u16;
        b.cells[idx2].color_id = 33;
        b.cells[idx2].layers = 2;
        let idx_old = b.idx(12, 10);
        b.cells[idx_old].old_core_faction = fid as u16;
        b.cells[idx_old].set_old_core_ttl(5);
    }
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = if fid < fid_enemy {
        (fid, fid_enemy)
    } else {
        (fid_enemy, fid)
    };
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
                 VALUES(99,1,'宗主',99,?,'2026')").bind(u_other).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                 VALUES(1,99,?,'2026')").bind(fid).execute(&state.pool).await.unwrap();
    // 非勢力主による解散は 403 で拒否される
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_member"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let res = dissolve_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ds_leader"),
        Path(fid),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    let cause: String = sqlx::query_scalar("SELECT payload_json->>'$.reason' FROM timelapse_events
        WHERE kind='protectorate_ended'").fetch_one(&state.pool).await.unwrap();
    assert_eq!(cause, "dissolved");
    // 1) DB の勢力・メンバー・戦争がクリアされ、タイムラプス履歴は残る
    let f_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f_cnt, 0);
    let hist_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_history WHERE faction_id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(hist_cnt, 1);
    let war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a = ? OR faction_b = ?",
    )
    .bind(fid)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_cnt, 0);
    let l_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let m_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u_member)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(l_fid, 0);
    assert_eq!(m_fid, 0);

    // 2) 盤面と DB チャンクが両方クリアされる
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(12, 10)].old_core_faction, 0);
    }
    let reloaded_chunks: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT chunk_id, data FROM chunks WHERE season_id = 1")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    let mut reloaded_board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (cid, bytes) in reloaded_chunks {
        reloaded_board.load_chunk_bytes(cid as usize, &bytes).unwrap();
    }
    assert_eq!(reloaded_board.cells[reloaded_board.idx(10, 10)].faction_id, 0);
    assert_eq!(reloaded_board.cells[reloaded_board.idx(11, 10)].faction_id, 0);
    assert_eq!(reloaded_board.cells[reloaded_board.idx(12, 10)].old_core_faction, 0);

    // 3) メンバー通知は非操作者のみに保存され、イベントに dissolved / actor_user_id が含まれる
    let m_notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '勢力解散'",
    )
    .bind(u_member)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let l_notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '勢力解散'",
    )
    .bind(u_leader)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(m_notif_cnt, 1);
    assert_eq!(l_notif_cnt, 0);

    let f_ev = bcast_rx.try_recv().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&f_ev[1..]).unwrap();
    assert_eq!(ev["type"], "faction_deleted");
    assert_eq!(ev["reason"], "dissolved");
    assert_eq!(ev["actor_user_id"], u_leader);

    // 4) 解放された色枠・勢力名を別ユーザーが再利用できる
    let _ = u_enemy;
    let _ = u_other;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_other"),
            Json(CreateFactionPayload {
                name: "解散テスト藩".into(),
                color_id: 33,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn update_auto_paint_strategy_validation_and_war_end_resets() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_a = insert_test_user(&state.pool, "st_a", "tok_st_a").await;
    let uid_a2 = insert_test_user(&state.pool, "st_a2", "tok_st_a2").await;
    let _uid_b = insert_test_user(&state.pool, "st_b", "tok_st_b").await;
    let _uid_c = insert_test_user(&state.pool, "st_c", "tok_st_c").await;
    let mut ip_seq = 1u16;
    let mut next_addr = || -> SocketAddr {
        ip_seq += 1;
        SocketAddr::from(([127, 0, 1, (ip_seq & 0xff) as u8], 10000))
    };

    for (tok, name, cid, x) in [
        ("tok_st_a", "StratA", 1, 10),
        ("tok_st_b", "StratB", 2, 40),
        ("tok_st_c", "StratC", 3, 70),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(next_addr()),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: name.into(),
                    color_id: cid,
                    x: Some(x),
                    y: Some(10),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1. 平時: invade は 400、defend の自勢力/不存在勢力指定は 400、他勢力指定は 200
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Invade),
                strategy_faction_id: Some(0),
                expected_faction_id: Some(fid_a),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_a),
                expected_faction_id: Some(fid_a),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(9999),
                expected_faction_id: Some(fid_a),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_b),
                expected_faction_id: Some(fid_a),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2. A-B 開戦（1国戦争）: invade で B を指定しても単一相手のため strategy_faction_id は 0 に正規化
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = crate::db::war_pair(fid_a as u16, fid_b as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();

    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(1),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Invade),
                strategy_faction_id: Some(fid_c),
                expected_faction_id: Some(fid_a),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let one_war_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Invade),
            strategy_faction_id: Some(fid_b),
            expected_faction_id: Some(fid_a),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(one_war_res.status(), StatusCode::OK);
    let one_war_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(one_war_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(one_war_json["auto_paint_strategy"], "invade");
    assert_eq!(one_war_json["auto_paint_strategy_faction_id"], 0);

    // 3. A-C 開戦（2国戦争）: invade + fid_b 指定がそのまま保存され get_me に反映される
    let (fa2, fc2) = crate::db::war_pair(fid_a as u16, fid_c as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa2).bind(fc2).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();

    let two_war_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Invade),
            strategy_faction_id: Some(fid_b),
            expected_faction_id: Some(fid_a),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(two_war_res.status(), StatusCode::OK);
    let me_res = get_me(ConnectInfo(next_addr()), State(state.clone()), auth_headers("tok_st_a")).await;
    let me_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(me_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(me_json["auto_paint_strategy"], "invade");
    assert_eq!(me_json["auto_paint_strategy_faction_id"], fid_b);

    // 4. B と停戦承諾 → st_a は C との戦争が残るため invade 維持 + 対象のみ 0 にクリア、st_a2 の defend は維持
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload {
        expected_war: Some((None, now.clone())), target_faction_id: fid_b, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ab: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_b)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_b"),
            Path(prop_ab),
            Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    advance_ceasefires(&state, 30).await;
    let (st_after_ab, tgt_after_ab): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_ab, "invade");
    assert_eq!(tgt_after_ab, 0);

    let (def_st_ab, def_tgt_ab): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_ab, "defend");
    assert_eq!(def_tgt_ab, fid_b);

    // 5. C とも停戦承諾 → 戦争相手 0 になり st_a は default / 0 へ自動リセット（st_a2 の defend は維持）
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload {
        expected_war: Some((None, now.clone())), target_faction_id: fid_c, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ac: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_c)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_c"),
            Path(prop_ac),
            Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    advance_ceasefires(&state, 30).await;
    let (st_after_ac, tgt_after_ac): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_ac, "default");
    assert_eq!(tgt_after_ac, 0);

    // 6. B と再戦・invade 設定中に B を解散滅亡させる → st_a は default / 0 へ、st_a2 の defend は維持しつつ target=0 へクリア
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_b).bind(uid_a).execute(&state.pool).await.unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::dissolve_faction_in_tx(&mut tx, 1, fid_b).await.unwrap();
        tx.commit().await.unwrap();
    }
    let (st_after_dis, tgt_after_dis): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_dis, "default");
    assert_eq!(tgt_after_dis, 0);

    let (def_st_dis, def_tgt_dis): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_dis, "defend");
    assert_eq!(def_tgt_dis, 0);

    // 7. C と再戦・invade/defend 設定中に C を併合消滅させる → st_a は default / 0 へ、st_a2 の defend は維持しつつ target=0 へクリア
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa2).bind(fc2).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_c).bind(uid_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_c).bind(uid_a2).execute(&state.pool).await.unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::annex_faction_in_tx(&mut tx, 1, fid_c, fid_a)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let (st_after_anx, tgt_after_anx): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_anx, "default");
    assert_eq!(tgt_after_anx, 0);

    let (def_st_anx, def_tgt_anx): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_anx, "defend");
    assert_eq!(def_tgt_anx, 0);

    // 8. 2国戦争（B・C）で「侵攻: B」を設定中、Cと停戦してBのみ（1勢力）になった際に strategy_faction_id が 0 へ正規化されること
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    // 解散済みの C の代わりに新勢力 D を立てて A-D 開戦
    let uid_d = insert_test_user(&state.pool, "st_d", "tok_st_d").await;
    assert_eq!(
        create_faction(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_d"),
            Json(CreateFactionPayload {
                name: "StratD".into(),
                color_id: 4,
                x: Some(80),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_d: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratD'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let (fa_d, fd_a) = crate::db::war_pair(fid_a as u16, fid_d as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa_d).bind(fd_a).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_b).bind(uid_a).execute(&state.pool).await.unwrap();
    // A-D 停戦 → Aの残存戦争は B のみ（1件）になるため strategy='invade' 維持で strategy_faction_id=0 に正規化
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload {
        expected_war: Some((None, now.clone())), target_faction_id: fid_d, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ad: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_d)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_d"),
            Path(prop_ad),
            Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    advance_ceasefires(&state, 30).await;
    let (st_one_war, tgt_one_war): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_one_war, "invade");
    assert_eq!(tgt_one_war, 0);

    // 9. 無所属ユーザーは enabled: false でも strategy: Defend を保存すると 400 になること
    let _uid_unaff = insert_test_user(&state.pool, "st_unaff", "tok_st_unaff").await;
    let _ = uid_d;
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_unaff"),
            Json(AutoPaintConfigPayload {
                enabled: Some(false),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_a),
                expected_faction_id: Some(0),
                field_versions: Default::default(),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 10. 通常モードで defend（対象勢力指定あり）を保存した後、範囲モード（targeted）へ切替・保存しても通常用方針が保持され、
    //     さらに範囲モードのリクエスト内に strategy 指定が含まれていても既存方針は上書きされないこと
    sqlx::query("UPDATE users SET auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_d).bind(uid_a).execute(&state.pool).await.unwrap();
    let targeted_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(0),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![crate::board::AutoPaintRect {
                    x1: 10,
                    y1: 10,
                    x2: 11,
                    y2: 11,
                    color_id: None,
                }],
                cells: vec![],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(fid_a),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(targeted_res.status(), StatusCode::OK);
    let targeted_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(targeted_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(targeted_json["auto_paint_mode"], "targeted");
    assert_eq!(targeted_json["auto_paint_strategy"], "defend");
    assert_eq!(targeted_json["auto_paint_strategy_faction_id"], fid_d);

    let targeted_override_attempt = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(0),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Default),
            strategy_faction_id: Some(0),
            expected_faction_id: Some(fid_a),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(targeted_override_attempt.status(), StatusCode::OK);
    let (kept_st, kept_fid): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(kept_st, "defend");
    assert_eq!(kept_fid, fid_d);
}

#[tokio::test]
async fn freeze_during_write_lock_wait_rejects_dissolve_secession_settings_and_diplomacy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader_a = insert_test_user(&state.pool, "frz_la", "tok_frz_la").await;
    let rebel_a = insert_test_user(&state.pool, "frz_ra", "tok_frz_ra").await;
    let leader_b = insert_test_user(&state.pool, "frz_lb", "tok_frz_lb").await;
    for uid in [leader_a, rebel_a, leader_b] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let addr_la: SocketAddr = "198.51.100.41:12345".parse().unwrap();
    let addr_ra: SocketAddr = "198.51.100.42:12345".parse().unwrap();
    let addr_lb: SocketAddr = "198.51.100.43:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_la),
            State(state.clone()),
            auth_headers("tok_frz_la"),
            Json(CreateFactionPayload { name: "凍結検証A".into(), color_id: 2, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_lb),
            State(state.clone()),
            auth_headers("tok_frz_lb"),
            Json(CreateFactionPayload { name: "凍結検証B".into(), color_id: 3, x: Some(30), y: Some(30), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    let sid = state.current_season_id();
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_a).fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_b).fetch_one(&state.pool).await.unwrap();
    assert_eq!(
        join_faction(ConnectInfo(addr_ra), State(state.clone()), auth_headers("tok_frz_ra"), Path(fid_a))
            .await.status(),
        StatusCode::OK
    );

    // rebel_a に分離独立可能な自塗りマスを付与し、A-B 間に戦争を設定
    {
        let mut b = state.board.write();
        let idx_c = b.idx(11, 10);
        b.cells[idx_c].faction_id = fid_a as u16;
        b.cells[idx_c].color_id = 2;
        b.cells[idx_c].layers = 4;
        b.cells[idx_c].set_core(true);
        b.set_painter_in_place(11, 10, rebel_a as u32);
        b.mark_chunk_dirty(11, 10);
        for x in 12usize..=14 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 2;
            b.cells[idx].layers = 3;
            b.set_painter_in_place(x, 10, rebel_a as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 5, core_count = 2 WHERE id = ?")
        .bind(fid_a).execute(&state.pool).await.unwrap();
    let (fa, fb) = if fid_a < fid_b { (fid_a, fid_b) } else { (fid_b, fid_a) };
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (?, ?, ?, ?, ?)")
        .bind(sid).bind(fa).bind(fb).bind(fid_a).bind(crate::db::now_rfc3339())
        .execute(&state.pool).await.unwrap();

    // 事前セットアップのログ件数を基準にする
    let base_logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool).await.unwrap();

    // 1) 外交（停戦提案）: 書き込みロック待機中に凍結 -> 403 で拒否、提案・ログ不変
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            propose_ceasefire(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Json(CeasefireProposePayload {
            expected_war: None, target_faction_id: fid_b, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let props: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?")
            .bind(sid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(props, 0);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 2) 勢力設定（代表色変更）: 書き込みロック待機中に凍結 -> 403 で拒否、色・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            update_faction_settings(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Path(fid_a),
                Json(FactionSettingsPayload { expected_join_policy: None, color_id: Some(9), ..Default::default() }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let cid: i64 = sqlx::query_scalar("SELECT color_id FROM factions WHERE id = ?")
            .bind(fid_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!(cid, 2);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 3) 分離独立: 書き込みロック待機中に凍結 -> 403 で拒否、AP・盤面・外交・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let (min_pct_frz, max_pct_frz) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_ra = state.board.read().preview_secession(fid_a as u16, rebel_a as u32, min_pct_frz, max_pct_frz);
    let confirm_ra = crate::api::secession::secession_confirmation_token("tok_frz_ra", sid, rebel_a, fid_a, min_pct_frz, max_pct_frz, prev_ra.estimated_min_secede_cells, prev_ra.estimated_max_secede_cells);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = confirm_ra.clone();
        let h = tokio::spawn(async move {
            secede_from_faction(
                ConnectInfo(addr_ra),
                State(st),
                auth_headers("tok_frz_ra"),
                Path(fid_a),
                Json(SecedePayload {
                    name: "凍結後独立".into(),
                    color_id: 15,
                    expected_ap_cost: Some(100),
                    confirmation_token: Some(tok),
                }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let (ufid, uap): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!((ufid, uap), (fid_a, 500));
        let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(wars, 1);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 4) 勢力解散: 書き込みロック待機中に凍結 -> 403 で拒否、勢力・盤面・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            dissolve_faction(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Path(fid_a),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
            .bind(fid_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!(exists, 1);
        let idx = state.board.read().idx(10, 10);
        assert_eq!(state.board.read().cells[idx].faction_id, fid_a as u16);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }
}

#[tokio::test]
async fn extinct_factions_cannot_declare_join_or_grant_suzerain_alliance_invites() {
    let pool = init_memory_db().await.unwrap();
    let now = crate::db::now_rfc3339();
    for (fid, name, is_extinct) in [
        (1i64, "生存攻撃A", 0i64),
        (2i64, "生存保護P", 0i64),
        (3i64, "滅亡宗主S", 1i64),
        (4i64, "生存S同盟員D", 0i64),
        (5i64, "滅亡攻撃E", 1i64),
        (6i64, "招待後滅亡I", 0i64),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,?,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(is_extinct)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid_s: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'S同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0)")
        .bind(aid_s)
        .bind(aid_s)
        .execute(&pool)
        .await
        .unwrap();
    let aid_a: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'A同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,6,0)")
        .bind(aid_a)
        .bind(aid_a)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 1. 滅亡確定済みの勢力 E(5) からの宣戦は書き込み前に拒否される
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let err = crate::db::wars::declare_at_tick(&mut tx, 1, 5, 2, &now, 1).await;
    assert!(err.is_err(), "滅亡確定済み勢力は宣戦できないこと");
    tx.rollback().await.unwrap();
    let camp_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaigns").fetch_one(&pool).await.unwrap();
    let hist_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_history").fetch_one(&pool).await.unwrap();
    assert_eq!((camp_cnt, hist_cnt), (0, 0));

    // 2. 生存A(1) が生存保護国P(2) へ宣戦 -> 滅亡宗主S(3) とその同盟員D(4) に防衛枠・招待を作らない
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let sd_in_members: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_members WHERE war_id=? AND fid IN (3, 4))",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!sd_in_members, "滅亡宗主国Sおよびその同盟員Dに防衛枠・招待を作らないこと");
    assert!(!crate::db::wars::has_invitation(&pool, 1, 4, Some(war_id), None).await.unwrap());

    // 3. 招待後に滅亡確定した同盟員 I(6) は途中参戦できない
    assert!(crate::db::wars::has_invitation(&pool, 1, 6, Some(war_id), None).await.unwrap());
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=6")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!crate::db::wars::has_invitation(&pool, 1, 6, Some(war_id), None).await.unwrap());
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let joined = crate::db::wars::join_invited_at_tick(&mut tx, 1, war_id, 6, &now, 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!joined, "招待後に滅亡確定した国は途中参戦できないこと");
    let i_wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a=6 OR faction_b=6")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(i_wars, 0);
}

#[tokio::test]
async fn dissolution_resets_shared_encirclement_before_recapture() {
    for admin in [false, true] {
        let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
        let center = board.idx(20, 20);
        let gap = board.idx(19, 20);
        for y in 19..=21 {
            for x in 19..=21 {
                let idx = board.idx(x, y);
                let fid = if idx == gap { 1 } else if idx == center { 2 } else { 3 };
                board.cells[idx].faction_id = fid;
                board.cells[idx].color_id = fid as u8;
                board.cells[idx].layers = 1;
                board.cells[idx].set_core(idx != center);
            }
        }
        let home = board.idx(10, 10);
        board.cells[home].faction_id = 2;
        board.cells[home].color_id = 2;
        board.cells[home].layers = 1;
        board.cells[home].set_core(true);
        board.cell_encirclement.insert(center, crate::board::CellEncirclement {
            owner_faction_id: 2, ticks: 9,
        });
        let state = crate::api::tests::abandon::setup_abandon_state(board).await;
        state.game_rules.write().supply_cut_abandon_ticks = 0;
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,?,2,9)")
            .bind(center as i64).execute(&state.pool).await.unwrap();
        sqlx::raw_sql("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,ever_had_territory,created_at)
            VALUES(3,1,'Ally',3,0,7,7,1,'2026');
            INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,2,3,'2026');
            INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'Team',10);
            INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,1,1,1),(1,1,3,0);")
            .execute(&state.pool).await.unwrap();
        let addr = "127.0.0.1:12345".parse().unwrap();
        let response = if admin {
            state.cache_admin_session("del_admin".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
            admin_delete_faction(ConnectInfo(addr), State(state.clone()), auth_headers("del_admin"),
                Path(1), crate::api::tests::helpers::delete_faction_payload(&state, 1).await).await
        } else {
            dissolve_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ab_l"), Path(1)).await
        };
        assert_eq!(response.status(), StatusCode::OK);
        let query = "SELECT ticks FROM cell_encirclement WHERE season_id=1 AND cell_idx=?";
        assert_eq!(sqlx::query_scalar::<_, i64>(query).bind(center as i64)
            .fetch_optional(&state.pool).await.unwrap(), None);
        assert!(!state.board.read().cell_encirclement.contains_key(&center));
        {
            let mut board = state.board.write();
            let ally = board.cells[gap + 50];
            board.apply_cell_diffs_in_place(&[(19, 20, ally)]);
            let cid = board.chunk_id(19, 20);
            board.mark_index_dirty_ids(&[cid]);
        }
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(state.board.read().cell_encirclement[&center].ticks, 1);
        assert_eq!(sqlx::query_scalar::<_, i64>(query).bind(center as i64)
            .fetch_one(&state.pool).await.unwrap(), 1);
    }
}

use super::*;

#[tokio::test]
async fn stale_campaign_and_ceasefire_actor_is_rejected_before_mutation() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    for (user, fid, session) in [(2, 1, "tok_x"), (1, 2, "tok_x"), (1, 1, "tok_y")] {
        let mut h = auth_headers("tok_x");
        h.insert("x-logout-id", hash_session_token(&format!("logout:{session}")).parse().unwrap());
        h.insert("x-expected-user-id", user.to_string().parse().unwrap());
        h.insert("x-expected-faction-id", fid.to_string().parse().unwrap());
        let response = change_campaign(ConnectInfo(addr), State(state.clone()), h.clone(),
            Path(1), Json(WarAction::Join { expected_immediate: None, expected_waiting: None })).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = propose_ceasefire(ConnectInfo(addr), State(state.clone()), h,
            Json(CeasefireProposePayload { expected_war: Some((None, "2026".into())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None })).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn expired_cession_approval_preserves_proposal_and_war() {
    use crate::db::ceasefire_terms::{serialize_terms, terms_version_token, CeasefireTerm};
    let (state, addr) = two_leaders().await;
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for cell in &mut board.cells[..100_000] {
        cell.faction_id = 2;
        cell.layers = 1;
    }
    board.cells[0].set_core(true);
    board.cells[100_000].faction_id = 1;
    board.cells[100_000].layers = 1;
    board.cells[100_000].set_core(true);
    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    *state.board.write() = board;
    let terms = serialize_terms(&[CeasefireTerm::Cession {
        from_faction_id: 1, to_faction_id: 2, cell_count: 100_000, core_count: 0,
        spans: (0..100).map(|y| [y, 0, 999]).collect(), bbox: Some([0, 0, 999, 99]),
    }]).unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO ceasefire_proposals(season_id,from_faction_id,to_faction_id,proposed_by,created_at,expires_tick,effective_tick,terms_json)
         VALUES(1,1,2,1,'2026',10,20,?) RETURNING id",
    ).bind(&terms).fetch_one(&state.pool).await.unwrap();
    let resp = respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
        Path(id), Json(CeasefireRespondPayload {
            accept: true, expected_proposal_id: Some(id),
            expected_terms_version: Some(terms_version_token(&terms)), terms_display_version: Some(2),
        })).await;
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 65536).await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body:?}");
    assert!(std::str::from_utf8(&body).unwrap().contains("割譲対象の領土が残っていません"));
    let saved: (String, i64, i64) = sqlx::query_as(
        "SELECT terms_json,(SELECT COUNT(*) FROM diplomacy_wars),(SELECT COUNT(*) FROM ceasefire_schedules)
         FROM ceasefire_proposals WHERE id=?",
    ).bind(id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(saved, (terms, 1, 0));
}

#[tokio::test]
async fn individual_ceasefire_expiry_keeps_deadline_set_at_expiration() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let propose = || propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())), target_faction_id: 2,
            terms: Vec::new(), terms_display_version: None, counter_proposal_id: None,
        }));
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_expiry_cooldown_ticks = 2;
    advance_ceasefires(&state, 20).await;
    for limit in [1, 0, 5] {
        state.game_rules.write().ceasefire_expiry_cooldown_ticks = limit;
        assert_eq!(propose().await.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    advance_ceasefires(&state, 2).await;
    assert_eq!(propose().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn ceasefire_expiry_cooldown_and_late_acceptance() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let propose = || propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Json(CeasefireProposePayload { expected_war: Some((None, "2026".into())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }));
    let accept = |id| respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
        Path(id), Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }));
    assert_eq!(propose().await.status(), StatusCode::OK);
    let expired = advance_ceasefires(&state, 20).await;
    assert_eq!(expired[0].expired_offer, Some((1, 2)));
    assert_eq!(accept(1).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_expiry_cooldown_ticks = 2;
    advance_ceasefires(&state, 20).await;
    assert_eq!(propose().await.status(), StatusCode::TOO_MANY_REQUESTS);
    advance_ceasefires(&state, 2).await;
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_grace_ticks = 0;
    advance_ceasefires(&state, 19).await;
    assert_eq!(accept(3).await.status(), StatusCode::OK);
    assert_eq!(propose().await.status(), StatusCode::CONFLICT);
    let scheduled: i64 = sqlx::query_scalar("SELECT effective_tick-ticks FROM ceasefire_schedules CROSS JOIN membership_clock")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(scheduled, 11);
    let active = advance_ceasefires(&state, 11).await;
    assert_eq!(active[0].expired_offer, None);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT remaining_ticks FROM diplomacy_truces")
        .fetch_one(&state.pool).await.unwrap(),50);
}

#[tokio::test]
async fn respond_ceasefire_records_diplomacy_log_and_get_diplomacy_returns_500_on_db_error() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u1 = insert_test_user(&state.pool, "cf_u1", "tok_cf1").await;
    let _u2 = insert_test_user(&state.pool, "cf_u2", "tok_cf2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(CreateFactionPayload { name: "CF1".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Json(CreateFactionPayload { name: "CF2".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CF1'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CF2'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = war_pair(fid1 as u16, fid2 as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf1"),
            Json(CeasefireProposePayload {
                expected_war: Some((None, now.clone())),
                target_faction_id: fid2,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
        .bind(fid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1")
        .execute(&state.pool).await.unwrap();
    let stale = respond_ceasefire(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cf2"), Path(prop_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    ).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa).bind(fb).bind(&now).execute(&state.pool).await.unwrap();

    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf2"),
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
        StatusCode::OK
    );

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'diplomacy' AND faction_id = ?",
    )
    .bind(fid2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1, "停戦応答も diplomacy ログへ記録されるべきです");

    state.pool.close().await;
    let dip_err = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(dip_err.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn ceasefire_events_notify_parties_with_names() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_a = insert_test_user(&state.pool, "u_cf_a", "tok_cf_a").await;
    let u_b = insert_test_user(&state.pool, "u_cf_b", "tok_cf_b").await;
    let u_c = insert_test_user(&state.pool, "u_cf_c", "tok_cf_c").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for (tok, name, cid) in [
        ("tok_cf_a", "停戦国A", 1),
        ("tok_cf_b", "停戦国B", 2),
        ("tok_cf_c", "第三国C", 3),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload { name: name.into(), color_id: cid, x: Some(99), y: Some(cid), expected_ap_cost: None }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let (fa, fb) = war_pair(fid_a as u16, fid_b as u16);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(16);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::channel(16);
    let (tx_c, mut rx_c) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_a, "tok_cf_a".to_string(), tx_a);
    state.register_ws_user_sender(u_b, "tok_cf_b".to_string(), tx_b);
    state.register_ws_user_sender(u_c, "tok_cf_c".to_string(), tx_c);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 停戦提案 -> 当事者 A, B にのみ送信され、第三者 C および全体ブロードキャストには流れない
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_a"),
            Json(CeasefireProposePayload {
                expected_war: Some((None, now.clone())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx_a, &mut rx_b] {
        let f = rx.try_recv().expect("当事者に停戦提案通知が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "ceasefire_proposed");
        assert_eq!(ev["from_faction_name"], "停戦国A");
        assert_eq!(ev["to_faction_name"], "停戦国B");
        assert_eq!(ev["actor_user_id"], u_a);
        let (rows, _) = crate::db::list_user_notifications(
            &state.pool, state.current_season_id(), u_b, 20,
        ).await.unwrap();
        let ws_id = ev["id"].as_i64().unwrap();
        assert!(rows.iter().any(|n| !n.read && n.proposal_id == Some(ws_id)));
    }
    assert!(rx_c.try_recv().is_err(), "第三者には停戦提案通知が届かない");
    let f_pub_prop = bcast_rx
        .try_recv()
        .expect("停戦提案時は公開ログ更新シグナルのみ全体ブロードキャストされるべきです");
    let ev_pub_prop: serde_json::Value = serde_json::from_slice(&f_pub_prop[1..]).unwrap();
    assert_eq!(ev_pub_prop["type"], "public_log_updated");
    assert!(bcast_rx.try_recv().is_err(), "ceasefire_proposed は全体ブロードキャストされない");

    let prop_id: i64 =
        sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
            .bind(fid_a)
            .fetch_one(&state.pool)
            .await
            .unwrap();

    // 2) 停戦却下 -> 当事者 A, B にのみ送信され、第三者 C には届かない
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_b"),
            Path(prop_id),
            Json(CeasefireRespondPayload {
                accept: false,
                expected_proposal_id: None,
                expected_terms_version: None,
                terms_display_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx_a, &mut rx_b] {
        let f = rx.try_recv().expect("当事者に停戦却下通知が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "ceasefire_rejected");
        assert_eq!(ev["proposal_id"], prop_id);
        assert_eq!(ev["from_faction_name"], "停戦国A");
        assert_eq!(ev["to_faction_name"], "停戦国B");
        assert_eq!(ev["actor_user_id"], u_b);
    }
    assert!(rx_c.try_recv().is_err(), "第三者には停戦却下通知が届かない");
    let f_pub_rej = bcast_rx
        .try_recv()
        .expect("停戦却下時は公開ログ更新シグナルのみ全体ブロードキャストされるべきです");
    let ev_pub_rej: serde_json::Value = serde_json::from_slice(&f_pub_rej[1..]).unwrap();
    assert_eq!(ev_pub_rej["type"], "public_log_updated");
    assert!(bcast_rx.try_recv().is_err(), "ceasefire_rejected は全体ブロードキャストされない");

    // 3) 再提案して停戦成立 -> ceasefire_scheduled が全体ブロードキャストされ両勢力名を含む
    // テスト内で停戦却下直後の再提案を検証するため、却下クールダウンをリセットする
    state.ceasefire_reject_cooldown.clear();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_a"),
            Json(CeasefireProposePayload {
                expected_war: Some((None, now.clone())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    while bcast_rx.try_recv().is_ok() {}
    let prop_id2: i64 =
        sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
            .bind(fid_a)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    // WSを消費する前に別端末が履歴を取得しても、新提案だけ未読になる。
    let response = list_notifications(
        ConnectInfo(addr), State(state.clone()), logout_headers("tok_cf_b"),
        axum::extract::Query(ListNotificationsQuery { limit: None }),
    ).await;
    assert_eq!(response.status(), StatusCode::OK);
    let history: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    let items = history["items"].as_array().unwrap();
    assert!(items.iter().any(|n| n["proposal_id"] == prop_id && n["read"] == true));
    assert!(items.iter().any(|n| n["proposal_id"] == prop_id2 && n["read"] == false));
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_b"),
            Path(prop_id2),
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
    let f_acc = bcast_rx.try_recv().expect("停戦成立は全体ブロードキャストされるべきです");
    let ev_acc: serde_json::Value = serde_json::from_slice(&f_acc[1..]).unwrap();
    assert_eq!(ev_acc["type"], "ceasefire_scheduled");
    assert_eq!(ev_acc["from_faction_name"], "停戦国A");
    assert_eq!(ev_acc["to_faction_name"], "停戦国B");
    assert_eq!(ev_acc["actor_user_id"], u_b);
}

#[tokio::test]
async fn ceasefire_duration_rules_validation_and_truce_creation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // デフォルト停戦期間は 50 Tick
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 50);

    // GameRulesConfig バリデーション確認 (0..=1000)
    let mut valid_zero = crate::board::GameRulesConfig::default();
    valid_zero.ceasefire_duration_ticks = 0;
    assert!(valid_zero.validate().is_ok());

    let mut valid_max = crate::board::GameRulesConfig::default();
    valid_max.ceasefire_duration_ticks = 1000;
    assert!(valid_max.validate().is_ok());

    let mut invalid_over = crate::board::GameRulesConfig::default();
    invalid_over.ceasefire_duration_ticks = 1001;
    assert!(invalid_over.validate().is_err());

    // 管理者 API で停戦期間を変更できること（不正値 1001 は 400、有効値 5 は 200）
    state.cache_admin_session(
        "adm_truce_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_truce_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let bad_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(invalid_over),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let mut rules_5 = crate::board::GameRulesConfig::default();
    rules_5.ceasefire_duration_ticks = 5;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(rules_5),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 5);

    // 2勢力を作成し、戦争 → 停戦提案 → 承認で残り 5 Tick の停戦期間が作成される
    let _u1 = insert_test_user(&state.pool, "truce_u1", "tok_truce_1").await;
    let _u2 = insert_test_user(&state.pool, "truce_u2", "tok_truce_2").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_1"),
            Json(CreateFactionPayload { name: "停戦国A".into(), color_id: 1, x: Some(90), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_2"),
            Json(CreateFactionPayload { name: "停戦国B".into(), color_id: 2, x: Some(90), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let (fa, fb) = crate::db::war_pair(f1 as u16, f2 as u16);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let prop_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_truce_1"),
        Json(CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: f2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?")
        .bind(f1)
        .bind(f2)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let resp_acc = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_truce_2"),
        Path(prop_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(resp_acc.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_acc.into_body(), usize::MAX).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let persisted: String = sqlx::query_scalar(
        "SELECT message FROM user_notifications WHERE kind = 'ceasefire' AND title = '停戦予定' AND is_read = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["notification_message"], persisted);

    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "ceasefire_scheduled");
    assert_eq!(ev["effective_in"], 30);
    advance_ceasefires(&state, 29).await;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(),1);
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();

    let dip_resp = get_diplomacy(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(dip_resp.status(), StatusCode::OK);
    let dip_bytes = axum::body::to_bytes(dip_resp.into_body(), usize::MAX).await.unwrap();
    let dip_json: serde_json::Value = serde_json::from_slice(&dip_bytes).unwrap();
    let truces = dip_json["truces"].as_array().unwrap();
    assert_eq!(truces.len(), 1);
    assert_eq!(truces[0]["faction_a"], fa);
    assert_eq!(truces[0]["faction_b"], fb);
    assert_eq!(truces[0]["remaining_ticks"], 5);

    // 停戦期間を 0 に設定した場合は新規停戦に truces が登録されないこと
    state.ceasefire_accept_cooldown.clear();
    let mut rules_0 = crate::board::GameRulesConfig::default();
    rules_0.ceasefire_duration_ticks = 0;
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
    sqlx::query("DELETE FROM diplomacy_truces")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_1"),
            Json(CeasefireProposePayload {
        expected_war: Some((None, now.clone())), target_faction_id: f2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_id2: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?")
        .bind(f1)
        .bind(f2)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_2"),
            Path(prop_id2),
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
    let truce_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truce_cnt, 0, "ceasefire_duration_ticks=0 の場合は停戦期間レコードが作られないべきです");
}

#[tokio::test]
async fn respond_ceasefire_accept_marks_reverse_mutual_proposal_notification_read() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cf_u1', 'h', 30, 1, ?), (2, 'cf_u2', 'h', 30, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?)), (?, 2, ?, unixepoch(?))")
        .bind(hash_session_token("tok_cf1"))
        .bind(&now)
        .bind(&exp)
        .bind(hash_session_token("tok_cf2"))
        .bind(&now)
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?), (2, 1, 'F2', 2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1 -> 2, 2 -> 1 の双方から停戦提案を出す
    sqlx::query("CREATE TRIGGER fail_notice BEFORE INSERT ON user_notifications BEGIN SELECT RAISE(ABORT, 'test'); END")
        .execute(&state.pool).await.unwrap();
    let failed = propose_ceasefire(
        ConnectInfo("127.0.0.1:1001".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(count, 0);
    sqlx::query("DROP TRIGGER fail_notice").execute(&state.pool).await.unwrap();

    let p1 = propose_ceasefire(
        ConnectInfo("127.0.0.1:1001".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p1.status(), StatusCode::OK);
    let p2 = propose_ceasefire(
        ConnectInfo("127.0.0.1:1002".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 1, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p2.status(), StatusCode::OK);

    let pid_1_to_2: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 1 AND to_faction_id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let resp = respond_ceasefire(
        ConnectInfo("127.0.0.1:1002".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Path(pid_1_to_2),
        Json(crate::api::diplomacy::CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let unread_offers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        unread_offers, 0,
        "相互停戦承諾時は送信側・受信側双方の ceasefire_offer 通知が既読化されるべきです"
    );
}

#[tokio::test]
async fn cancel_ceasefire_works_enforces_permissions_marks_notification_read_and_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();

    // F1: 1(勢力主), 3(副主), 4(一般メンバー) / F2: 2(勢力主)
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cf_l1', 'h', 30, 1, ?), (2, 'cf_l2', 'h', 30, 2, ?), (3, 'cf_v1', 'h', 30, 1, ?), (4, 'cf_m1', 'h', 30, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?)), (?, 2, ?, unixepoch(?)), (?, 3, ?, unixepoch(?)), (?, 4, ?, unixepoch(?))",
    )
    .bind(hash_session_token("tok_l1"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_l2"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_v1"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_m1"))
    .bind(&now)
    .bind(&exp)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '赤国', 1, 1, ?), (2, 1, '青国', 2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 3, 1, ?), (1, 4, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:1010".parse().unwrap();

    // 1. 勢力1 -> 勢力2 へ停戦提案
    let p_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p_resp.status(), StatusCode::OK);

    let pid: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 1 AND to_faction_id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 2. 権限・対象境界チェック: 一般メンバー(403) / 宛先勢力(403) / 存在しないID(404)
    let r_member = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m1"),
        Path(pid),
    )
    .await;
    assert_eq!(r_member.status(), StatusCode::FORBIDDEN);

    let r_target = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l2"),
        Path(pid),
    )
    .await;
    assert_eq!(r_target.status(), StatusCode::FORBIDDEN);

    let r_missing = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Path(999_999),
    )
    .await;
    assert_eq!(r_missing.status(), StatusCode::NOT_FOUND);

    // 3. 副主による取り下げが成功し、DB削除・行動ログ記録・相手通知既読化が行われる
    let r_cancel = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_v1"),
        Path(pid),
    )
    .await;
    assert_eq!(r_cancel.status(), StatusCode::OK);

    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
            .bind(pid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);

    let unread_offers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 2 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_offers, 0, "取り下げ後に相手側の ceasefire_offer 通知が既読化されるべきです");

    let log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE season_id = 1 AND category = 'diplomacy' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(log_summary.contains("青国") && log_summary.contains("取下"));

    // 4. 取り下げ後に相手が応答しても 404
    let r_respond = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l2"),
        Path(pid),
        Json(crate::api::diplomacy::CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(r_respond.status(), StatusCode::NOT_FOUND);

    // 5. 取り下げ直後の再提案はクールダウンで 429 になり、clear_faction_cooldowns で掃除される
    let r_repropose = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(r_repropose.status(), StatusCode::TOO_MANY_REQUESTS);

    state.clear_faction_cooldowns(1);
    assert!(state.ceasefire_cancel_cooldown.is_empty());

    let r_repropose_after = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
    expected_war: Some((None, now.clone())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
    )
    .await;
    assert_eq!(r_repropose_after.status(), StatusCode::OK);
}

/// 課題5: 個別停戦の承認・拒否で通知履歴が提案削除・既読更新・発効予約・ログと同一TXで保存され、
/// 履歴保存エラー時は提案・既読・発効予約が変わらず、正常時は履歴で確認できることを検証。
#[tokio::test]
async fn respond_ceasefire_persists_notifications_atomically_and_rolls_back_on_error() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_x"),
            Json(CeasefireProposePayload {
        expected_war: Some((None, "2026".into())), target_faction_id: 2, terms: Vec::new(), terms_display_version: None, counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 履歴保存をトリガで意図的に失敗させ、承認がロールバックされることを確認
    sqlx::query(
        "CREATE TRIGGER fail_notif_insert BEFORE INSERT ON user_notifications
         BEGIN SELECT RAISE(ABORT, 'simulated notification failure'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let failed = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_y"),
        Path(1),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // 提案・発効予約・通知がすべて元のまま
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceasefire_proposals WHERE id=1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceasefire_schedules")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM user_notifications WHERE title='停戦予定'"
        )
        .fetch_one(&state.pool)
        .await
        .unwrap(),
        0
    );

    // トリガ解除後は正常に確定し、承認者(2)は既読・提案者(1)は未読で履歴に残る
    sqlx::query("DROP TRIGGER fail_notif_insert")
        .execute(&state.pool)
        .await
        .unwrap();
    let ok = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_y"),
        Path(1),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, is_read FROM user_notifications WHERE title='停戦予定' ORDER BY user_id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![(1, 0), (2, 1)]);
}

#[tokio::test]
async fn ceasefire_terms_validation_privacy_and_counter_proposal_flow() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    // 無条件停戦 JSON の後方互換デシリアライズ
    let legacy: CeasefireProposePayload =
        serde_json::from_str(r#"{"target_faction_id":2}"#).unwrap();
    assert_eq!(legacy.target_faction_id, 2);
    assert!(legacy.terms.is_empty());
    assert!(legacy.counter_proposal_id.is_none());

    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 1;
        b.cells[idx].set_core(core);
    };
    // A(1): (10..=12, 10), 中核 (10,10)
    set_cell(&mut board, 10, 10, 1, 1, true);
    set_cell(&mut board, 11, 10, 1, 1, false);
    set_cell(&mut board, 12, 10, 1, 1, false);
    // B(2): (13..=15, 10), 中核 (15,10)（Aと(12,10)-(13,10)で隣接）
    set_cell(&mut board, 13, 10, 2, 2, false);
    set_cell(&mut board, 14, 10, 2, 2, false);
    set_cell(&mut board, 15, 10, 2, 2, true);
    // C(3): 第三勢力（遠方）
    set_cell(&mut board, 30, 30, 3, 3, true);
    // D(4): B の保護国
    set_cell(&mut board, 25, 25, 4, 4, true);

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    for (uid, tok, fname, color, terr, core) in [
        (1i64, "tok_a", "FacA", 1i64, 3i64, 1i64),
        (2, "tok_b", "FacB", 2, 3, 1),
        (3, "tok_c", "FacC", 3, 1, 1),
        (4, "tok_d", "FacD", 4, 1, 1),
    ] {
        insert_test_user(&state.pool, fname, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(uid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(uid)
        .bind(fname)
        .bind(color)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(uid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 2, 4, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 検証エラー（非隣接・全領土・全中核・スパン上限超過・存在しない保護国解除・解除なしの多段保護）
    let bad_non_adj = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 11, 11]],
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_non_adj.status(), StatusCode::BAD_REQUEST);

    let bad_all_terr = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 10, 12]],
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_all_terr.status(), StatusCode::BAD_REQUEST);

    let bad_all_core = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: vec![[10, 13, 13], [10, 15, 15]],
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_all_core.status(), StatusCode::BAD_REQUEST);

    let too_many_spans: Vec<[u16; 3]> = (0..4001)
        .map(|i| [(i / 50) as u16, ((i % 50) * 2) as u16, ((i % 50) * 2) as u16])
        .collect();
    let bad_spans = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: too_many_spans,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_spans.status(), StatusCode::BAD_REQUEST);

    let bad_missing_rel = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::ReleaseProtectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_missing_rel.status(), StatusCode::CONFLICT);

    // 解除なしでは B が D の宗主国なので保護国化不可（多段保護禁止）
    let bad_multi_prot = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_multi_prot.status(), StatusCode::CONFLICT);

    // 2. 同一条約内で「Dの保護解除＋AがBを保護国化」＋両方向割譲（領土交換）が成功する
    let ok_prop = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[10, 12, 12]],
                },
                CeasefireTermInput::Cession {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    spans: vec![[10, 13, 13]],
                },
                CeasefireTermInput::ReleaseProtectorate {
                    suzerain_faction_id: 2,
                    protectorate_faction_id: 4,
                },
                CeasefireTermInput::Protectorate {
                    suzerain_faction_id: 1,
                    protectorate_faction_id: 2,
                },
            ],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(ok_prop.status(), StatusCode::OK);
    let prop_body = axum::body::to_bytes(ok_prop.into_body(), 1024 * 64)
        .await
        .unwrap();
    let prop_json: serde_json::Value = serde_json::from_slice(&prop_body).unwrap();
    let prop_id = prop_json["id"].as_i64().unwrap();

    // 3. 秘匿性: 当事者(A, B)のみ詳細閲覧可、第三者(C)は 403 かつ GET /api/diplomacy でも terms が見えない
    let detail_b = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(prop_id),
    )
    .await;
    assert_eq!(detail_b.status(), StatusCode::OK);
    let detail_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_b.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail_b_json["can_accept"], true);
    assert_eq!(detail_b_json["terms"].as_array().unwrap().len(), 4);

    let detail_c = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c"),
        Path(prop_id),
    )
    .await;
    assert_eq!(detail_c.status(), StatusCode::FORBIDDEN);

    let dip_c = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_c")).await;
    let dip_c_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_c.into_body(), 1024 * 128)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(dip_c_json["ceasefire_proposals"][0].get("terms").is_none());
    assert!(dip_c_json["ceasefire_schedules"].as_array().unwrap().is_empty());

    let dip_a = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_a")).await;
    let dip_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_a.into_body(), 1024 * 128)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        dip_a_json["ceasefire_proposals"][0]["terms"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // 4. 逆提案: B が A の提案 ID を指定して逆提案すると、元提案が削除されクールダウンなしで新案が登録される
    let counter_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 1,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 12, 12]],
            }],
            terms_display_version: None, counter_proposal_id: Some(prop_id),
        }),
    )
    .await;
    assert_eq!(counter_resp.status(), StatusCode::OK);
    let counter_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(counter_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    let counter_id = counter_json["id"].as_i64().unwrap();
    assert_ne!(counter_id, prop_id);

    let old_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(prop_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(old_exists, 0);

    // A がさらに逆提案して承認できる（却下クールダウン未発生）
    let counter_back = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::ReleaseProtectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 4,
            }],
            terms_display_version: None, counter_proposal_id: Some(counter_id),
        }),
    )
    .await;
    assert_eq!(counter_back.status(), StatusCode::OK);
    let counter_back_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(counter_back.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 条件付き提案は terms_version と expected_proposal_id が必須（未指定・不一致は 409 で提案・戦争状態を変えない）
    let detail_back = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
    )
    .await;
    assert_eq!(detail_back.status(), StatusCode::OK);
    let detail_back_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_back.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    let back_version = detail_back_json["terms_version"].as_str().unwrap().to_string();
    assert!(back_version.starts_with("v1:"));

    let acc_missing = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 5], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_missing.status(), StatusCode::CONFLICT);

    let acc_stale = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 4], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id),
            expected_terms_version: Some("v1:0000000000000000".to_string()),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_stale.status(), StatusCode::CONFLICT);

    let acc_wrong_id = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id + 999),
            expected_terms_version: Some(back_version.clone()),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_wrong_id.status(), StatusCode::CONFLICT);

    let still_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(counter_back_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(still_exists, 1);
    let war_still_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a = 1 AND faction_b = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_still_exists, 1);

    let acc = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id),
            expected_terms_version: Some(back_version),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc.status(), StatusCode::OK);

    // 発効待ち詳細 API も当事者(A, B)のみ閲覧でき、第三者(C)は 403
    let sched_a = get_scheduled_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Path(2),
    )
    .await;
    assert_eq!(sched_a.status(), StatusCode::OK);
    let sched_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(sched_a.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sched_a_json["is_scheduled"], true);
    assert_eq!(sched_a_json["terms"].as_array().unwrap().len(), 1);

    let sched_c = get_scheduled_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c"),
        Path(2),
    )
    .await;
    assert_eq!(sched_c.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ceasefire_propose_rejects_shrunk_cession_and_preserves_original_proposal() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 2;
        b.cells[idx].set_core(core);
        b.cell_painters[idx] = u32::from(fid);
    };
    // A(1): (10..=12, 10), 中核 (10,10)
    set_cell(&mut board, 10, 10, 1, 1, true);
    set_cell(&mut board, 11, 10, 1, 1, false);
    set_cell(&mut board, 12, 10, 1, 1, false);
    // B(2): (13..=15, 10), 中核 (15,10)
    set_cell(&mut board, 13, 10, 2, 2, false);
    set_cell(&mut board, 14, 10, 2, 2, false);
    set_cell(&mut board, 15, 10, 2, 2, true);
    // C(3): 奪取者（(11,10) は既に C のものになった想定）
    set_cell(&mut board, 11, 10, 3, 3, false);
    set_cell(&mut board, 30, 30, 3, 3, true);

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4200".parse().unwrap();
    for (id, name, tok) in [(1i64, "A", "tok_a"), (2, "B", "tok_b"), (3, "C", "tok_c")] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 2, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();

    // 元提案 A → B（無条件）
    let orig_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(orig_resp.status(), StatusCode::OK);
    let orig_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(orig_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // B が逆提案: A→B は指定 2マス (11,10)-(12,10) だが (11,10) は既に C 所有で有効 1マス、B→A は 1マス不変
    let shrunk_resp = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4200))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 1,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[10, 11, 12]],
                },
                CeasefireTermInput::Cession {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    spans: vec![[10, 13, 13]],
                },
            ],
            terms_display_version: None, counter_proposal_id: Some(orig_id),
        }),
    )
    .await;
    assert_eq!(shrunk_resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(shrunk_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "cession_terms_changed");
    assert_eq!(body["diff"]["requested_cell_count"], 2);
    assert_eq!(body["diff"]["active_cell_count"], 1);
    assert_eq!(body["diff"]["lost_cell_count"], 1);
    assert_eq!(body["diff"]["active_spans"], serde_json::json!([[10, 12, 12]]));

    // 差し戻し時は元提案がそのまま残る
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(orig_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // スパン合計上限 4000 / 4001 の境界確認（正規化後）
    let spans_2000: Vec<[u16; 3]> = (0..2000u16).map(|i| [i, 0, 0]).collect();
    let spans_2001: Vec<[u16; 3]> = (0..2001u16).map(|i| [i, 0, 0]).collect();
    let ok_4000 = crate::db::ceasefire_terms::validate_terms_structure(
        1,
        2,
        &[
            CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: spans_2000.clone(),
            },
            CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: spans_2000.clone(),
            },
        ],
        4096,
        4096,
    );
    assert!(ok_4000.is_ok(), "合計4000スパンは許可されること");
    let err_4001 = crate::db::ceasefire_terms::validate_terms_structure(
        1,
        2,
        &[
            CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: spans_2000,
            },
            CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: spans_2001,
            },
        ],
        4096,
        4096,
    );
    assert!(err_4001.is_err(), "合計4001スパンは拒否されること");
}

#[tokio::test]
async fn counter_proposal_marks_both_old_notifications_read_and_keeps_new_unread() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    for (id, name, tok) in [(1i64, "A", "tok_a"), (2, "B", "tok_b")] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 1, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. A → B と B → A の両方向に既存提案を作る
    let p_a = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4301))),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(p_a.status(), StatusCode::OK);
    let p_a_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(p_a.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    let p_b = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4302))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 1,
            terms: vec![],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(p_b.status(), StatusCode::OK);

    // 2. B が A の提案(p_a_id)に対して逆提案（両方向の旧案が削除・置換される）
    let counter = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4303))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 1,
            terms: vec![],
            terms_display_version: None, counter_proposal_id: Some(p_a_id),
        }),
    )
    .await;
    assert_eq!(counter.status(), StatusCode::OK);

    // 3. B 側（A→B の旧案）は未読0件、A 側（B→A の旧案は既読、新案だけ未読1件）
    let b_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications
         WHERE season_id = 1 AND user_id = 2 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_unread, 0, "B 側の旧案通知は既読になること");

    let a_rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT title, is_read FROM user_notifications
         WHERE season_id = 1 AND user_id = 1 AND action_kind = 'ceasefire_offer' ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(a_rows.len(), 2);
    assert_eq!(a_rows[0], ("停戦提案".to_string(), 1), "A 側の旧案通知は既読");
    assert_eq!(a_rows[1], ("停戦の逆提案".to_string(), 0), "A 側の新案通知のみ未読");

    // 表示済みの旧案の通知 ID で既読を送っても、同じ相手の新案に波及しない。
    let ids: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, proposal_id FROM user_notifications WHERE season_id=1 AND user_id=1
         AND action_kind='ceasefire_offer' ORDER BY id"
    ).fetch_all(&state.pool).await.unwrap();
    assert_ne!(ids[0].1, ids[1].1);
    let mut conn = state.pool.acquire().await.unwrap();
    for (idx, read) in [(0, 0_i64), (1, 1_i64)] {
        crate::db::mark_user_notifications_read(&mut conn, 1, 1, false, &[ids[idx].0]).await.unwrap();
        let flag: i64 = sqlx::query_scalar("SELECT is_read FROM user_notifications WHERE id=?")
            .bind(ids[1].0).fetch_one(&mut *conn).await.unwrap();
        assert_eq!(flag, read);
    }
}

#[tokio::test]
async fn joint_ceasefire_closes_stale_defender_invite_while_keeping_exited_suzerain_war() {
    let pool = init_memory_db().await.unwrap();
    let now = crate::db::now_rfc3339();
    for (fid, name) in [
        (1i64, "攻撃A"),
        (2i64, "保護P"),
        (3i64, "脱退宗主S"),
        (4i64, "防衛同盟T"),
        (5i64, "未参戦同盟U"),
        (6i64, "別戦役敵B"),
        (7i64, "別戦役同盟C"),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid_def: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'防衛同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0),(1,?,5,0)")
        .bind(aid_def)
        .bind(aid_def)
        .bind(aid_def)
        .execute(&pool)
        .await
        .unwrap();
    let aid_other: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'別同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,6,1),(1,?,7,0)")
        .bind(aid_other)
        .bind(aid_other)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 戦役1: A(1) -> P(2)、S(3)自動参戦、T(4)防衛参戦、U(5)未参戦招待
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    assert!(crate::db::wars::join_invited(&mut tx, 1, war_id, 4, &now).await.unwrap());
    // 別戦役2: 対象外の確認用（declare_at_tick で C(7) が未参戦招待済み）
    let war_other = crate::db::wars::declare_at_tick(&mut tx, 1, 6, 2, &now, 1)
        .await
        .unwrap();
    // 戦績を記録
    sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=3, faction_b_captures=2 WHERE war_id=? AND faction_a=1 AND faction_b=3")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    // A-P を個別停戦、S(3) が防衛同盟を脱退（A-S と A-T が残る）
    sqlx::query("DELETE FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=2")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=3")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // 発効前: U(5) には招待がある
    assert!(crate::db::wars::has_invitation(&pool, 1, 5, Some(war_id), None).await.unwrap());

    // T 側の一括停戦を発効させる
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let ended = crate::db::ceasefires::end_joint_at_tick(&mut tx, 1, war_id, 5, &now, 2)
        .await
        .unwrap();
    assert!(ended);
    tx.commit().await.unwrap();

    // A-S と戦績は保持され、A-T は終了、U(5) の旧招待は失効、別戦役 C(7) の招待は維持
    let as_stats: Option<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=3",
    )
    .bind(war_id)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(as_stats, Some((3, 2)), "A-S戦と戦績が保持されること");
    let at_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=4)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!at_exists, "A-T戦は一括停戦で終了すること");
    assert!(
        !crate::db::wars::has_invitation(&pool, 1, 5, Some(war_id), None).await.unwrap(),
        "停戦した同盟の未参戦国U(5)の招待・API参戦資格が失効すること"
    );
    let u_in_members: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_members WHERE war_id=? AND fid=5)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!u_in_members, "U(5)の古い招待行が削除されること");
    assert!(
        crate::db::wars::has_invitation(&pool, 1, 7, Some(war_other), None).await.unwrap(),
        "別戦役の正当な招待には影響しないこと"
    );
}

#[tokio::test]
async fn ceasefire_protectorate_term_enforces_rank_limit_and_higher_rank() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.current_game_rules();
        rules.protectorate_suzerain_rank_limit = 1;
        *state.game_rules.write() = rules;
    }

    // 3 勢力作成: 1位(id=1, terr=100), 2位(id=2, terr=50), 3位(id=3, terr=10)
    for (id, name, tok, terr) in [
        (1i64, "Rank1", "tok_cf_rk_1", 100i64),
        (2, "Rank2", "tok_cf_rk_2", 50),
        (3, "Rank3", "tok_cf_rk_3", 10),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .bind(terr)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 2, 3, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    // 盤面上で 1-2-3 が隣接するように配置する
    {
        let mut board = state.board.write();
        for (x, fid) in [(10usize, 1u16), (11, 2), (12, 3)] {
            let idx = board.idx(x, 10);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(true);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 下位(2位) → 上位(1位) を保護国化: 409
    let resp_lower = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4401))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 1,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 1,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_lower.status(), StatusCode::CONFLICT);

    // 2. 2位 → 3位 を保護国化（上限=1 の圏外）: 409
    let resp_out_of_limit = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4402))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 3,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_out_of_limit.status(), StatusCode::CONFLICT);

    // 3. 上位(1位) → 下位(2位) を保護国化（上限=1 の圏内）: 200
    let resp_ok = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4403))),
        State(state.clone()),
        auth_headers("tok_cf_rk_1"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_ok.status(), StatusCode::OK);

    // 4. 上限=0（無制限）にすると 2位 → 3位 も 200 になる
    {
        let mut rules = state.current_game_rules();
        rules.protectorate_suzerain_rank_limit = 0;
        *state.game_rules.write() = rules;
    }
    let resp_unlim = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 4], 4404))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 3,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_unlim.status(), StatusCode::OK);
}

#[tokio::test]
async fn ceasefire_composite_protectorate_rejects_disconnecting_cession_on_propose_detail_and_accept() {
    use crate::db::ceasefire_terms::{
        serialize_terms, terms_version_token, CeasefireTerm, CeasefireTermInput,
        PROTECTORATE_CONNECTIVITY_ERR,
    };

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // A(1): terr=4, core=3 (本土(2,2),(3,2),(4,2) + 飛び地(34,35)), B(2): terr=1, core=1 ((35,35))
    for (id, name, tok, terr, core) in [
        (1i64, "A", "tok_comp_a", 4i64, 3i64),
        (2, "B", "tok_comp_b", 1, 1),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut board = state.board.write();
        for (x, y, fid, is_core) in [
            (2usize, 2usize, 1u16, true),
            (3, 2, 1, true),
            (4, 2, 1, true),
            (34, 35, 1, false),
            (35, 35, 2, true),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(is_core);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 提案 API: 409 + 地理条件メッセージ
    let prop_resp = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4601))),
        State(state.clone()),
        auth_headers("tok_comp_a"),
        Json(CeasefireProposePayload {
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[35, 34, 34]],
                },
                CeasefireTermInput::Protectorate {
                    suzerain_faction_id: 1,
                    protectorate_faction_id: 2,
                },
            ],
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::CONFLICT);
    let prop_body = String::from_utf8(
        axum::body::to_bytes(prop_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        prop_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected body: {prop_body}"
    );

    // 2. DB に既存提案を置いた場合の詳細 API と承認 API でも同じ理由で不可
    let terms_json = serialize_terms(&[
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[35, 34, 34]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([34, 35, 34, 35]),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ])
    .unwrap();
    let version = terms_version_token(&terms_json);
    let pid: i64 = sqlx::query_scalar(
        "INSERT INTO ceasefire_proposals(season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick, terms_json)
         VALUES (1, 1, 2, 1, '2026', 10, 20, ?) RETURNING id",
    )
    .bind(&terms_json)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let slots = state.encirclement_diag_sem.acquire_many(
        state.encirclement_diag_sem.available_permits() as u32,
    ).await.unwrap();
    let busy = get_ceasefire_proposal(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4602))),
        State(state.clone()), auth_headers("tok_comp_b"), Path(pid),
    ).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(slots);
    let detail_resp = get_ceasefire_proposal(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4602))),
        State(state.clone()),
        auth_headers("tok_comp_b"),
        Path(pid),
    )
    .await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail_json["can_accept"], serde_json::json!(false));
    let detail_str = detail_json.to_string();
    assert!(
        detail_str.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected detail: {detail_str}"
    );

    let accept_resp = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4603))),
        State(state.clone()),
        auth_headers("tok_comp_b"),
        Path(pid),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(pid),
            expected_terms_version: Some(version),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(accept_resp.status(), StatusCode::CONFLICT);
    let accept_body = String::from_utf8(
        axum::body::to_bytes(accept_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        accept_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected accept body: {accept_body}"
    );
}

#[tokio::test]
async fn third_party_cannot_probe_ceasefire_terms_via_respond() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    for (id, name, tok) in [
        (1i64, "A", "tok_probe_a"),
        (2, "B", "tok_probe_b"),
        (3, "C", "tok_probe_c"),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 1, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();

    let terms_json = serialize_terms(&[CeasefireTerm::PointTransfer {
        from_faction_id: 2,
        to_faction_id: 1,
        amount: 500,
    }])
    .unwrap();
    let pid: i64 = sqlx::query_scalar(
        "INSERT INTO ceasefire_proposals(season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick, terms_json)
         VALUES (1, 1, 2, 1, '2026', 10, 20, ?) RETURNING id",
    )
    .bind(&terms_json)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 第三者 (勢力3 leader=u3) が承認APIを叩いても条件エラー (409 client_upgrade_required) を漏らさず 403 を返す
    let resp = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 9], 4609))),
        State(state.clone()),
        auth_headers("tok_probe_c"),
        Path(pid),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn ceasefire_detail_retries_reconquest_between_db_and_board() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};
    let path = std::env::temp_dir().join(format!("detail-{}.db", rand::random::<u64>()));
    let pool = crate::db::init_db(&path).await.unwrap();
    let mut board = Board::from_terrain(50,50,&[1;2500]);
    for (x,y,fid,core) in [
        (1,1,1,true),(2,1,1,true),(3,1,1,false),(4,1,1,false),(4,2,1,false),
        (5,2,2,true),(6,2,2,false),
    ] {
        let idx = board.idx(x,y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(core);
    }
    let state = Arc::new(AppState::new(test_config(),pool,board,MapGenParams::default_with_seed(1),1));
    let uid = insert_test_user(&state.pool,"reader","tok_detail").await;
    sqlx::query("UPDATE users SET faction_id=2 WHERE id=?").bind(uid).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,created_at)
        VALUES (1,1,'A',1,10,5,2,'2026'),(2,1,'B',2,1,2,1,'2026')")
        .execute(&state.pool).await.unwrap();
    let terms = serialize_terms(&[
        CeasefireTerm::Cession { from_faction_id:1,to_faction_id:2,spans:vec![[2,3,4]],
            cell_count:2, core_count:0,bbox:None },
        CeasefireTerm::Protectorate { suzerain_faction_id:1,protectorate_faction_id:2 },
    ]).unwrap();
    sqlx::query("INSERT INTO ceasefire_proposals(id,season_id,from_faction_id,to_faction_id,proposed_by,created_at,expires_tick,effective_tick,terms_json)
        VALUES(1,1,1,2,10,'2026',10,20,?)").bind(terms).execute(&state.pool).await.unwrap();
    let read = || get_ceasefire_proposal(ConnectInfo("127.0.0.1:5601".parse().unwrap()),
        State(state.clone()),auth_headers("tok_detail"),Path(1));
    async fn body(response: Response) -> serde_json::Value {
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(),usize::MAX).await.unwrap()).unwrap()
    }
    let old = body(read().await).await;
    assert_eq!(old["can_accept"], true, "{old}");
    let arrived = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *state.ceasefire_detail_gate.lock() = Some((arrived.clone(),resume.clone()));
    let recapture = async {
        arrived.notified().await;
        let guard = state.action_mutex.lock().await;
        sqlx::query("UPDATE factions SET territory_count=6 WHERE id=1").execute(&state.pool).await.unwrap();
        {
            let mut board = state.board.write();
            let idx = board.idx(3,2);
            board.cells[idx].faction_id=1;
            board.cells[idx].layers=1;
            board.mark_chunk_dirty(3,2);
            state.bump_paint_version(1,0,1);
        }
        drop(guard);
        resume.notify_one();
    };
    let (response, ()) = tokio::join!(read(), recapture);
    let new = body(response).await;
    assert_eq!(new["can_accept"], true, "{new}");
    assert_eq!(new["terms"][0]["active_cell_count"], 2, "{new}");
    sqlx::query("UPDATE factions SET territory_count=5 WHERE id=1").execute(&state.pool).await.unwrap();
    assert_eq!(body(read().await).await["can_accept"], false);
    let guard = state.action_mutex.lock().await;
    assert_eq!(read().await.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(guard);
    state.pool.close().await;
    crate::state::remove_test_db(&path).await;
}

#[tokio::test]
async fn recovered_extinct_party_cannot_schedule_peace_before_cleanup() {
    let (state, addr) = two_leaders().await;
    for sql in [
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'W1')",
        "INSERT INTO ceasefire_proposals(season_id,from_faction_id,to_faction_id,proposed_by,created_at,expires_tick,effective_tick) VALUES(1,2,1,2,'2026',10,20)",
        "UPDATE factions SET is_extinct=1 WHERE id=1",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    for (token, target, counter) in [("tok_x", 2, None), ("tok_y", 1, None), ("tok_x", 2, Some(1))] {
        let r = propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers(token),
            Json(CeasefireProposePayload {
                target_faction_id: target, expected_war: Some((None, "W1".into())),
                terms: vec![], terms_display_version: None, counter_proposal_id: counter,
            })).await;
        assert_eq!(r.status(), StatusCode::CONFLICT);
    }
    let respond = |accept| respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Path(1), Json(CeasefireRespondPayload {
            accept, expected_proposal_id: None, expected_terms_version: None, terms_display_version: None,
        }));
    assert_eq!(respond(true).await.status(), StatusCode::CONFLICT);
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM ceasefire_proposals),
        (SELECT count(*) FROM ceasefire_schedules), (SELECT count(*) FROM user_notifications)")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(counts, (1, 0, 0));
    assert_eq!(respond(false).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn draft_is_bound_to_original_war() {
    let (state, addr) = two_leaders().await;
    let send = |expected_war| propose_ceasefire(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Json(CeasefireProposePayload { target_faction_id: 2, expected_war, terms_display_version: None, counter_proposal_id: None,
            terms: vec![crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer {
                from_faction_id: 1, to_faction_id: 2, amount: 1,
            }],
        }),
    );
    sqlx::query("UPDATE factions SET points=10").execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'W1')")
        .execute(&state.pool).await.unwrap();
    let draft = Some((None, "W1".to_owned()));
    assert_eq!(send(None).await.status(), StatusCode::CONFLICT);
    sqlx::query("DELETE FROM diplomacy_wars").execute(&state.pool).await.unwrap();
    assert!(!send(draft.clone()).await.status().is_success());
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'W2')")
        .execute(&state.pool).await.unwrap();
    assert_eq!(send(draft).await.status(), StatusCode::CONFLICT);
    for query in ["SELECT count(*) FROM ceasefire_proposals", "SELECT count(*) FROM user_notifications"] {
        assert_eq!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(query)).fetch_one(&state.pool).await.unwrap(), 0);
    }
    assert_eq!(send(Some((None, "W2".into()))).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn alliance_ceasefire_requires_leader_configured_duration_and_current_display() {
    use crate::db::ceasefire_terms::{terms_version_token, CeasefireTermInput};
    let (state, addr) = two_leaders().await;
    for sql in [
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')",
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'Ally',9)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2)",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    for (fid, ticks, status) in [(1,100,StatusCode::CONFLICT),(2,101,StatusCode::CONFLICT),(2,100,StatusCode::OK)] {
        let response = propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
            Json(CeasefireProposePayload { expected_war: Some((None, "2026".into())), target_faction_id: 2,
                terms: vec![
                    CeasefireTermInput::DisbandAlliance { faction_id: fid, alliance_id: 1 },
                    CeasefireTermInput::AllianceBan { faction_id: 2, ticks },
                ], terms_display_version: None, counter_proposal_id: None })).await;
        assert_eq!(response.status(), status, "{:?}", axum::body::to_bytes(response.into_body(), 65536).await.unwrap());
    }
    let (id, raw): (i64, String) = sqlx::query_as("SELECT id, terms_json FROM ceasefire_proposals")
        .fetch_one(&state.pool).await.unwrap();
    for (version, status) in [(2,StatusCode::CONFLICT),(3,StatusCode::OK)] {
        let resp = respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
            Path(id), Json(CeasefireRespondPayload {
                accept: true, expected_proposal_id: Some(id),
                expected_terms_version: Some(terms_version_token(&raw)), terms_display_version: Some(version),
            })).await;
        assert_eq!(resp.status(), status);
    }
}

#[tokio::test]
async fn counter_requires_display_version_before_replacing_alliance_terms() {
    use crate::db::ceasefire_terms::CeasefireTermInput::*;
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let payment = PointTransfer { from_faction_id:2,to_faction_id:1,amount:1 };
    let send = |target, terms, counter, version| propose_ceasefire(ConnectInfo(addr), State(state.clone()),
        auth_headers(if target==2 {"tok_x"} else {"tok_y"}), Json(CeasefireProposePayload {
            expected_war: Some((None,"2026".into())), target_faction_id:target, terms,
            counter_proposal_id:counter, terms_display_version:version,
        }));
    assert_eq!(send(2, vec![AllianceBan { faction_id:2,ticks:100 },payment.clone()],None,None).await.status(), StatusCode::OK);
    let snapshot = || sqlx::query_as::<_,(i64,String,i64)>(
        "SELECT id,terms_json,(SELECT count(*) FROM user_notifications WHERE user_id=2 AND is_read=0)
         FROM ceasefire_proposals").fetch_one(&state.pool);
    let before = snapshot().await.unwrap();
    assert!(before.2>0);
    assert_eq!(send(1,vec![payment.clone()],Some(before.0),Some(2)).await.status(),StatusCode::CONFLICT);
    assert_eq!(snapshot().await.unwrap(),before);
    assert_eq!(send(1,vec![payment],Some(before.0),Some(3)).await.status(),StatusCode::OK);
    assert!(!snapshot().await.unwrap().1.contains("alliance_ban"));
}

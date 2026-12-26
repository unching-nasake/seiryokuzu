use super::*;

#[tokio::test]
async fn annexation_offer_and_request_reject_combined_members_over_limit() {
    let (state, addr, fid_a, fid_b, _, _) = setup_annexation().await;
    // A（2人）から B（1人）への併合は、どちらから送っても上限を超える。
    state.game_rules.write().faction_max_members = 2;
    let offer = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_al"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    let request = request_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"),
        Json(CessionRequestPayload { from_faction_id: fid_a, mode: "all".into(), spans: vec![], agreed_debt_floor: Some(0) }),
    ).await;
    for resp in [offer, request] {
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("勢力の人数上限"));
    }
    assert_eq!(state.cession_eval_limiter.entry_count_for_test(), 0);
}

#[tokio::test]
async fn expired_annexation_is_cancelled_even_when_over_capacity() {
    let (state, addr, _, fid_b, _, _) = setup_annexation().await;
    let offer = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_al"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(offer.status(), StatusCode::OK);
    let body = axum::body::to_bytes(offer.into_body(), usize::MAX).await.unwrap();
    let id = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["id"].as_i64().unwrap();

    state.game_rules.write().faction_max_members = 2;
    {
        let mut board = state.board.write();
        let idx = board.idx(10, 10);
        board.cells[idx].faction_id = 0;
        board.cells[idx].set_core(false);
        let cid = board.chunk_id(10, 10);
        board.mark_index_dirty_ids(&[cid]);
    }
    let resp = respond_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"), Path(id),
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    ).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE id = ?")
        .bind(id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn annexation_offer_by_vice_is_forbidden_even_for_missing_target() {
    let (state, addr, _, fid_b, _, _) = setup_annexation().await;
    let resp = propose_cession(
        ConnectInfo(addr), State(state), auth_headers("tok_anx_av"),
        Json(CessionProposePayload { target_faction_id: fid_b + 1, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cession_all_annexes_faction_transfers_all_members_and_cleans_state() {
    let (state, addr, fid_a, fid_b, a_lead, a_vice) = setup_annexation().await;
    state.board.write().set_painter_in_place(10, 10, a_lead as u32);
    // 自動塗り設定・Aへの申請インターバル・戦争・旧中核を設定して併合時のリセット・掃除を確認
    sqlx::query("UPDATE users SET auto_paint_enabled = 1, auto_paint_mode = 'targeted' WHERE id IN (?, ?)")
        .bind(a_lead).bind(a_vice).execute(&state.pool).await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO faction_join_request_cooldowns (season_id, faction_id, user_id, expires_at_unix) VALUES (1, ?, ?, 4102444800)")
        .bind(fid_a).bind(a_vice).execute(&state.pool).await.unwrap();
    let (fa, fb) = crate::db::war_pair(fid_a as u16, fid_b as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    {
        let mut b = state.board.write();
        let idx_old = b.idx(70, 70);
        b.cells[idx_old].faction_id = fid_b as u16;
        b.cells[idx_old].color_id = 25;
        b.cells[idx_old].layers = 1;
        b.cells[idx_old].old_core_faction = fid_a as u16;
        b.cells[idx_old].set_old_core_ttl(5);
    }

    // 副主による全領土割譲提案は 403
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_av"),
            Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
        ).await.status(),
        StatusCode::FORBIDDEN
    );

    assert_eq!(state.cession_eval_limiter.entry_count_for_test(), 0);

    // 上限ちょうどなら提案できる。
    state.game_rules.write().faction_max_members = 3;
    let prop_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_al"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX).await.unwrap()
    ).unwrap()["id"].as_i64().unwrap();

    // 送信側副主による併合提案の取り下げは 403
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_av"),
            Path(prop_id),
        ).await.status(),
        StatusCode::FORBIDDEN
    );

    let preview = || async {
        let detail = get_cession_proposal(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"), Path(prop_id),
        ).await;
        let detail: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(detail.into_body(), usize::MAX).await.unwrap(),
        ).unwrap();
        detail
    };
    let initial = preview().await;
    assert_eq!(initial["member_count"], 2);
    assert_eq!(initial["to_member_count"], 1);
    assert_eq!(initial["faction_max_members"], 3);
    let old_token = initial["confirmation_token"].as_str().unwrap().to_owned();
    let newcomer = insert_test_user(&state.pool, "anx_new", "tok_anx_new").await;
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_new"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        respond_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"), Path(prop_id),
            Json(CessionRespondPayload {
                accept: true, expire_if_empty: false, confirmation_token: Some(old_token), accepted_debt_floor: None,
            }),
        ).await.status(),
        StatusCode::CONFLICT
    );
    let updated = preview().await;
    assert_eq!(updated["member_count"], 3);
    assert_eq!(updated["to_member_count"], 1);
    // 提案後に重ね塗りした分も併合時に引き継ぐ
    {
        let mut b = state.board.write();
        let idx = b.idx(10, 10);
        b.cells[idx].layers = 3;
    }

    sqlx::query("INSERT INTO alliances (id,season_id,name,color_id) VALUES (1,1,'Alliance',1)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id,alliance_id,faction_id) VALUES (1,1,?)")
        .bind(fid_a).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO campaigns (id,season_id,started_at) VALUES (1,1,?)")
        .bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO war_members (war_id,fid,name,attacking,joined) VALUES (1,?,'AnnexA',1,1)")
        .bind(fid_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE diplomacy_wars SET war_id=1 WHERE season_id=1")
        .execute(&state.pool).await.unwrap();
    let mut events = state.broadcast_tx.subscribe();
    state.game_rules.write().faction_max_members = 3;
    let over_limit = respond_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"),
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    ).await;
    assert_eq!(over_limit.status(), StatusCode::CONFLICT);
    state.game_rules.write().faction_max_members = 4;
    let refreshed = preview().await;
    assert_eq!(refreshed["faction_max_members"], 4);
    let token = refreshed["confirmation_token"].as_str().unwrap().to_owned();
    // 併合前の塗り記録がキャッシュにも盤面にも存在する状態で承認する。
    let rankings = || get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    assert_eq!(rankings().await.status(), StatusCode::OK);
    let committed = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *state.annexation_committed_hook.lock() = Some((committed.clone(), resume.clone()));
    let accept = respond_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"),
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: Some(token), accepted_debt_floor: None }),
    );
    let check_boundary = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), committed.notified()).await.unwrap();
        assert_eq!(rankings().await.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(state.read_player_rankings_cache(1, std::time::Duration::from_secs(60)).is_err());
        resume.notify_one();
    };
    let (acc_resp, ()) = tokio::join!(accept, check_boundary);
    assert_eq!(acc_resp.status(), StatusCode::OK);
    let after = rankings().await;
    assert_eq!(after.status(), StatusCode::OK);
    let rows: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(after.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert!(!rows.as_array().unwrap().iter().any(|r| r["user_id"] == a_lead));
    let acc_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(acc_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(acc_json["is_annexation"], true);
    assert_eq!(acc_json["transferred_members"], 3);
    let mut types = Vec::new();
    while let Ok(frame) = events.try_recv() {
        if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
            types.push(event["type"].clone());
        }
    }
    for kind in ["alliance_changed", "campaign_changed"] {
        assert_eq!(types.iter().filter(|t| **t == kind).count(), 1);
    }

    // A は消滅し、faction_history には残っていること
    let a_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid_a).fetch_one(&state.pool).await.unwrap();
    assert_eq!(a_exists, 0);
    let hist_name: String = sqlx::query_scalar("SELECT name FROM faction_history WHERE season_id = 1 AND faction_id = ?")
        .bind(fid_a).fetch_one(&state.pool).await.unwrap();
    assert_eq!(hist_name, "AnnexA");

    // A の全メンバーが B へ一般メンバー（非副主、自動塗り無効化）として移籍し、ブロックも消えていること
    for uid in [a_lead, a_vice, newcomer] {
        let (ufid, ap_en): (i64, i64) = sqlx::query_as("SELECT faction_id, auto_paint_enabled FROM users WHERE id = ?")
            .bind(uid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(ufid, fid_b);
        assert_eq!(ap_en, 0);
        let is_v: i64 = sqlx::query_scalar(
            "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
        )
        .bind(fid_b).bind(uid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(is_v, 0);
    }
    let jrc_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE faction_id = ?")
        .bind(fid_a).fetch_one(&state.pool).await.unwrap();
    assert_eq!(jrc_cnt, 0);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(war_cnt, 0);

    // 盤面セル・旧中核クリア検証
    {
        let b = state.board.read();
        let c10 = b.cells[b.idx(10, 10)];
        assert_eq!(c10.faction_id, fid_b as u16);
        assert_eq!(c10.color_id, 25);
        assert_eq!(c10.layers, 3);
        assert!(!c10.is_core());
        let c70 = b.cells[b.idx(70, 70)];
        assert_eq!(c70.old_core_faction, 0);
        assert_eq!(c70.old_core_ttl(), 0);
    }
}

#[tokio::test]
async fn cession_annexation_marks_third_party_cession_and_member_notifications_read() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_lead = insert_test_user(&state.pool, "nr_a", "tok_nr_a").await;
    let _b_lead = insert_test_user(&state.pool, "nr_b", "tok_nr_b").await;
    let c_lead = insert_test_user(&state.pool, "nr_c", "tok_nr_c").await;
    let _d_lead = insert_test_user(&state.pool, "nr_d", "tok_nr_d").await;
    let applicant = insert_test_user(&state.pool, "nr_app", "tok_nr_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for (tok, name, cid, x, y) in [
        ("tok_nr_a", "NrA", 1, 10, 10),
        ("tok_nr_b", "NrB", 2, 9, 10),
        ("tok_nr_c", "NrC", 3, 12, 10),
        ("tok_nr_d", "NrD", 4, 10, 12),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr), State(state.clone()), auth_headers(tok),
                Json(CreateFactionPayload { name: name.into(), color_id: cid, x: Some(x), y: Some(y), expected_ap_cost: None }),
            ).await.status(), StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'NrA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'NrB'").fetch_one(&state.pool).await.unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'NrC'").fetch_one(&state.pool).await.unwrap();
    let fid_d: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'NrD'").fetch_one(&state.pool).await.unwrap();

    // A, D に非中核領土を1マスずつ追加（C には A の (11,10)、A には D の (10,11) が隣接する）
    {
        let mut b = state.board.write();
        for (x, y, fid, cid) in [(11usize, 10usize, fid_a as u16, 1u8), (10usize, 11usize, fid_d as u16, 4u8)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = cid;
            b.cells[idx].layers = 1;
        }
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?").bind(fid_a).execute(&state.pool).await.unwrap();

    // A -> C へ部分割譲提案（C 宛てに cession_offer 通知が生成される）
    let ac_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_nr_a"),
        Json(CessionProposePayload { target_faction_id: fid_c, mode: "partial".into(), spans: vec![[10, 11, 11]], expected_core_count: None }),
    ).await;
    assert_eq!(ac_resp.status(), StatusCode::OK);
    let ac_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ac_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap()["id"].as_i64().unwrap();

    // D -> A へ部分割譲提案（A 宛てに cession_offer 通知が生成される）
    let da_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_nr_d"),
        Json(CessionProposePayload { target_faction_id: fid_a, mode: "partial".into(), spans: vec![[11, 10, 10]], expected_core_count: None }),
    ).await;
    assert_eq!(da_resp.status(), StatusCode::OK);
    let da_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(da_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap()["id"].as_i64().unwrap();

    // A への参加申請（承認制にして join_request 通知を生成）
    sqlx::query("UPDATE factions SET join_policy = 1 WHERE id = ?").bind(fid_a).execute(&state.pool).await.unwrap();
    assert_eq!(
        request_join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_nr_app"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    let _ = applicant;
    let a_unread_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind IN ('cession_offer', 'join_request') AND is_read = 0",
    )
    .bind(a_lead).fetch_one(&state.pool).await.unwrap();
    assert_eq!(a_unread_before, 2);

    // A -> B へ併合提案し、B が承認
    let ab_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_nr_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(ab_resp.status(), StatusCode::OK);
    let ab_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ab_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap()["id"].as_i64().unwrap();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_nr_b"),
            Path(ab_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        ).await.status(),
        StatusCode::OK
    );

    // 第三者 C の A->C 割譲提案通知も既読化されていること
    let c_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(c_lead).bind(ac_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(c_unread, 0);

    // 併合された A の旧勢力主宛ての未読要対応通知（D->A 割譲提案・参加申請）も既読化されていること
    let a_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind IN ('cession_offer', 'join_request') AND is_read = 0",
    )
    .bind(a_lead).fetch_one(&state.pool).await.unwrap();
    assert_eq!(a_unread, 0);
    let _ = da_id;
}

#[tokio::test]
async fn cession_request_annexation_permissions_and_execution() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_leader = insert_test_user(&state.pool, "creq_ax_al", "tok_creq_ax_al").await;
    let a_vice = insert_test_user(&state.pool, "creq_ax_av", "tok_creq_ax_av").await;
    let _a_plain = insert_test_user(&state.pool, "creq_ax_ap", "tok_creq_ax_ap").await;
    let b_leader = insert_test_user(&state.pool, "creq_ax_bl", "tok_creq_ax_bl").await;
    let b_vice = insert_test_user(&state.pool, "creq_ax_bv", "tok_creq_ax_bv").await;
    let b_plain = insert_test_user(&state.pool, "creq_ax_bp", "tok_creq_ax_bp").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let addr2: SocketAddr = "127.0.0.2:12345".parse().unwrap();

    for (tok, name, cid, x, y) in [
        ("tok_creq_ax_al", "AxReqA", 1, 10, 10),
        ("tok_creq_ax_bl", "AxReqB", 2, 11, 10),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: name.into(),
                    color_id: cid,
                    x: Some(x),
                    y: Some(y),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(a_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(b_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for (tok, fid) in [
        ("tok_creq_ax_av", fid_a),
        ("tok_creq_ax_ap", fid_a),
        ("tok_creq_ax_bv", fid_b),
        ("tok_creq_ax_bp", fid_b),
    ] {
        assert_eq!(
            join_faction(ConnectInfo(addr), State(state.clone()), auth_headers(tok), Path(fid))
                .await
                .status(),
            StatusCode::OK
        );
    }
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_a)
        .bind(a_vice)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_b)
        .bind(b_vice)
        .execute(&state.pool)
        .await
        .unwrap();

    // 副主による全領土（併合）要求 -> 200
    let vice_req_resp = request_cession(
        ConnectInfo(addr2),
        State(state.clone()),
        auth_headers("tok_creq_ax_av"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            agreed_debt_floor: Some(0),
        }),
    )
    .await;
    assert_eq!(vice_req_resp.status(), StatusCode::OK);
    let vice_req_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(vice_req_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 送信側副主による併合要求取り下げ -> 200
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_ax_av"),
            Path(vice_req_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.cession_cancel_cooldown.clear();

    // 勢力主による併合要求 -> 200
    let req_resp = request_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_creq_ax_al"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            agreed_debt_floor: Some(0),
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);
    let req_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 相手側副主による併合要求取り下げは 403
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_ax_bv"),
            Path(req_id),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 送信側一般メンバーによる併合要求取り下げは 403
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_ax_ap"),
            Path(req_id),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 相手側副主による併合要求承認は 403
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_ax_bv"),
            Path(req_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 相手側勢力主による承認 -> 200 OK、B が消滅し全メンバーが A の一般メンバーへ移籍、通知既読化
    let acc_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_creq_ax_bl"),
        Path(req_id),
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    )
    .await;
    assert_eq!(acc_resp.status(), StatusCode::OK);
    let acc_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(acc_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(acc_json["is_annexation"], true);
    assert_eq!(acc_json["transferred_members"], 3);

    let b_exists: Option<i64> = sqlx::query_scalar("SELECT id FROM factions WHERE id = ?")
        .bind(fid_b)
        .fetch_optional(&state.pool)
        .await
        .unwrap();
    assert!(b_exists.is_none(), "併合後は B 勢力が消滅しているべき");

    for uid in [b_leader, b_vice, b_plain] {
        let (ufid, is_vice): (i64, i64) = sqlx::query_as(
            "SELECT u.faction_id, COALESCE(fm.is_vice_leader, -1) FROM users u LEFT JOIN faction_members fm ON fm.user_id = u.id WHERE u.id = ?",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(ufid, fid_a);
        assert_eq!(is_vice, 0, "移籍メンバーは一般メンバー（副主なし）になるべき");
    }

    let b_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id IN (?, ?) AND action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(b_leader)
    .bind(b_vice)
    .bind(req_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_unread, 0);
}

#[tokio::test]
async fn annexation_transfers_debt_and_positive_points_and_guards_debt_token() {
    let (state, addr, fid_a, fid_b, _, _) = setup_annexation().await;
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                 VALUES(1,?,?,'2026')").bind(fid_b).bind(fid_a).execute(&state.pool).await.unwrap();
    // A は負債 -350、B は残高 100
    sqlx::query("UPDATE factions SET points = -350 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 100 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    let preview = |tok: &'static str| {
        let state = state.clone();
        async move {
            let resp = get_cession_proposal(
                ConnectInfo(addr),
                State(state),
                auth_headers(tok),
                Path(prop_id),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            serde_json::from_slice::<serde_json::Value>(
                &axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
            )
            .unwrap()
        }
    };

    let detail = preview("tok_anx_bl").await;
    assert_eq!(detail["from_points"], -350);
    let stale_token = detail["confirmation_token"].as_str().unwrap().to_owned();

    // 承認直前の決算で A の負債が悪化した場合、古い確認トークンでは 409 で再確認を求める
    sqlx::query("UPDATE factions SET points = -500 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let conflict_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: Some(stale_token),
            accepted_debt_floor: Some(-350),
        }),
    )
    .await;
    assert_eq!(conflict_resp.status(), StatusCode::CONFLICT);

    // 最新詳細を取り直して承認すると、負債 -500 がそのまま B の 100 に加算され -400 になる
    let refreshed = preview("tok_anx_bl").await;
    assert_eq!(refreshed["from_points"], -500);
    let fresh_token = refreshed["confirmation_token"].as_str().unwrap().to_owned();
    let acc_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: Some(fresh_token),
            accepted_debt_floor: Some(-500),
        }),
    )
    .await;
    assert_eq!(acc_resp.status(), StatusCode::OK);
    let acc_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(acc_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(acc_json["transferred_points"], -500);

    let b_points: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(fid_b)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(b_points, -400);
    let cause: String = sqlx::query_scalar("SELECT payload_json->>'$.reason' FROM timelapse_events
        WHERE kind='protectorate_ended'").fetch_one(&state.pool).await.unwrap();
    assert_eq!(cause, "annexed");


    let debt_notif: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND message LIKE '%-500%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(debt_notif >= 1, "負債継承が通知本文に含まれるべき");
}

#[tokio::test]
async fn annex_faction_in_tx_carries_positive_points_and_saturates() {
    let (state, _, fid_a, fid_b, _, _) = setup_annexation().await;
    sqlx::query("UPDATE factions SET points = 250 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 100 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let res = crate::db::annex_faction_in_tx(&mut tx, 1, fid_a, fid_b)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(res.transferred_points, 250);
    let b_points: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(fid_b)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(b_points, 350);
}

#[tokio::test]
async fn annexation_rejects_extinct_recipient_and_rolls_back_all_changes() {
    let (state, addr, fid_a, fid_b, a_lead, _) = setup_annexation().await;
    // 残高 0 でも、また非ゼロ残高でも、復旧処理で is_extinct=1 になった隣接受取勢力への併合は 409 で拒否される
    for from_points in [0i64, -200i64, 300i64] {
        sqlx::query("UPDATE factions SET points = ? WHERE id = ?")
            .bind(from_points)
            .bind(fid_a)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE factions SET points = 50, is_extinct = 0 WHERE id = ?")
            .bind(fid_b)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM cession_proposals WHERE season_id = 1")
            .execute(&state.pool)
            .await
            .unwrap();

        let prop_resp = propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_anx_al"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "all".into(),
                spans: vec![],
                expected_core_count: None,
            }),
        )
        .await;
        assert_eq!(prop_resp.status(), StatusCode::OK);
        let prop_id = serde_json::from_slice::<serde_json::Value>(
            &axum::body::to_bytes(prop_resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap()["id"]
            .as_i64()
            .unwrap();

        // 復旧滅亡確定済み（領土は盤面に残っているが DB 上は is_extinct = 1）を再現
        sqlx::query("UPDATE factions SET is_extinct = 1 WHERE id = ?")
            .bind(fid_b)
            .execute(&state.pool)
            .await
            .unwrap();

        let resp = respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_anx_bl"),
            Path(prop_id),
            Json(CessionRespondPayload {
                accept: true,
                expire_if_empty: false,
                confirmation_token: None,
                accepted_debt_floor: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // 提案・領土・所属・残高が不変であること
        let prop_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE id = ?")
            .bind(prop_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(prop_count, 1);
        let (a_pts, b_pts): (i64, i64) = (
            sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
                .bind(fid_a)
                .fetch_one(&state.pool)
                .await
                .unwrap(),
            sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
                .bind(fid_b)
                .fetch_one(&state.pool)
                .await
                .unwrap(),
        );
        assert_eq!(a_pts, from_points);
        assert_eq!(b_pts, 50);
        let leader_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
            .bind(a_lead)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(leader_fid, fid_a);
        {
            let b = state.board.read();
            let idx = b.idx(10, 10);
            assert_eq!(b.cells[idx].faction_id, fid_a as u16);
        }

        // DB関数を直接呼んでもロールバックされ何も変更されないこと
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let err = crate::db::annex_faction_in_tx(&mut tx, 1, fid_a, fid_b)
            .await
            .err()
            .expect("滅亡確定済みの受取勢力への併合は失敗するべき");
        assert!(matches!(err, sqlx::Error::RowNotFound));
        tx.rollback().await.unwrap();
        let a_still_exists: Option<i64> = sqlx::query_scalar("SELECT id FROM factions WHERE id = ?")
            .bind(fid_a)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
        assert_eq!(a_still_exists, Some(fid_a));
    }

    // 双方生存時は通常成立する
    sqlx::query("UPDATE factions SET is_extinct = 0 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM cession_proposals WHERE season_id = 1 LIMIT 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ok_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    {
        let b = state.board.read();
        let idx = b.idx(10, 10);
        assert_eq!(b.cells[idx].faction_id, fid_b as u16);
    }
}

#[tokio::test]
async fn annexation_request_enforces_agreed_debt_floor_and_rejects_unknown_legacy_debt() {
    let (state, addr, fid_a, fid_b, a_lead, _) = setup_annexation().await;
    // 要求送信側: B（受取側）、承認側: A（消滅側）
    let assert_unchanged = |expected_a_pts: i64, expected_b_pts: i64, prop_id: i64, expected_notifs: i64| {
        let state = state.clone();
        async move {
            let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
                .bind(fid_a)
                .fetch_one(&state.pool)
                .await
                .unwrap();
            let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
                .bind(fid_b)
                .fetch_one(&state.pool)
                .await
                .unwrap();
            assert_eq!((a_pts, b_pts), (expected_a_pts, expected_b_pts));
            let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE id = ?")
                .bind(prop_id)
                .fetch_one(&state.pool)
                .await
                .unwrap();
            assert_eq!(exists, 1);
            let notif_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
                .fetch_one(&state.pool)
                .await
                .unwrap();
            assert_eq!(notif_cnt, expected_notifs);
            let leader_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
                .bind(a_lead)
                .fetch_one(&state.pool)
                .await
                .unwrap();
            assert_eq!(leader_fid, fid_a);
            let b = state.board.read();
            let idx = b.idx(10, 10);
            assert_eq!(b.cells[idx].faction_id, fid_a as u16);
        }
    };

    // 1) 要求送信前に残高が悪化した場合（同意額 -100 < 実残高 -500 なので 409 で作成拒否）
    sqlx::query("UPDATE factions SET points = -500 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let stale_req = request_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Json(CessionRequestPayload {
            from_faction_id: fid_a,
            mode: "all".into(),
            spans: vec![],
            agreed_debt_floor: Some(-100),
        }),
    )
    .await;
    assert_eq!(stale_req.status(), StatusCode::CONFLICT);
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cnt, 0);

    // 2) 残高 0 → -500: 同意額 0 で要求後、承認前に -500 に悪化 -> 409 無変更停止
    sqlx::query("UPDATE factions SET points = 0 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 100 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    let req_resp = request_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Json(CessionRequestPayload {
            from_faction_id: fid_a,
            mode: "all".into(),
            spans: vec![],
            agreed_debt_floor: Some(0),
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    let notifs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = -500 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let rej_0_to_500 = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(rej_0_to_500.status(), StatusCode::CONFLICT);
    assert_unchanged(-500, 100, prop_id, notifs_before).await;

    // 3) 同意額 -100 → 実残高 -500 -> 409 無変更停止
    sqlx::query("UPDATE cession_proposals SET agreed_debt_floor = -100 WHERE id = ?")
        .bind(prop_id)
        .execute(&state.pool)
        .await
        .unwrap();
    let rej_100_to_500 = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(rej_100_to_500.status(), StatusCode::CONFLICT);
    assert_unchanged(-500, 100, prop_id, notifs_before).await;

    // 4) 旧要求（agreed_debt_floor IS NULL）で負債あり -> 消滅側が accepted_debt_floor を送っても 409 無変更停止
    sqlx::query("UPDATE cession_proposals SET agreed_debt_floor = NULL WHERE id = ?")
        .bind(prop_id)
        .execute(&state.pool)
        .await
        .unwrap();
    let rej_legacy = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: Some(-500),
        }),
    )
    .await;
    assert_eq!(rej_legacy.status(), StatusCode::CONFLICT);
    assert_unchanged(-500, 100, prop_id, notifs_before).await;

    // 5) 負債が改善した場合（同意額 -500 → 実残高 -100）は承認 OK、B の残高は 100 + (-100) = 0
    sqlx::query("UPDATE cession_proposals SET agreed_debt_floor = -500 WHERE id = ?")
        .bind(prop_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = -100 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let ok_improved = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(ok_improved.status(), StatusCode::OK);
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(fid_b)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(b_pts, 0);
}

#[tokio::test]
async fn annexation_offer_requires_explicit_debt_confirmation_and_keeps_request_separate() {
    let (state, addr, fid_a, fid_b, _, _) = setup_annexation().await;
    // A（負債あり）から B への併合提案を作成
    sqlx::query("UPDATE factions SET points = -400 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 100 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_al"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 1) 旧タブ・確認情報なし（token も accepted_debt_floor も None） -> 409 無変更
    let no_confirm = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(no_confirm.status(), StatusCode::CONFLICT);

    // 2) token はあるが accepted_debt_floor を省略した旧タブ -> 409 無変更
    let detail: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_cession_proposal(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_anx_bl"),
                Path(prop_id),
            )
            .await
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let token = detail["confirmation_token"].as_str().unwrap().to_owned();
    let omitted_floor = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: Some(token.clone()),
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(omitted_floor.status(), StatusCode::CONFLICT);

    // 3) 0 確認後に負債 -400 が発生した場合 -> 409 無変更
    let zero_floor = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: Some(token.clone()),
            accepted_debt_floor: Some(0),
        }),
    )
    .await;
    assert_eq!(zero_floor.status(), StatusCode::CONFLICT);

    // 4) token 省略・accepted_debt_floor のみ -> 409 無変更
    let omitted_token = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: Some(-400),
        }),
    )
    .await;
    assert_eq!(omitted_token.status(), StatusCode::CONFLICT);

    // 5) 最新確認トークン + 負債下限額 -400 で正当に承認 OK
    let ok_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_anx_bl"),
        Path(prop_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: Some(token),
            accepted_debt_floor: Some(-400),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
        .bind(fid_b)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(b_pts, -300);
}

#[tokio::test]
async fn annex_faction_in_tx_saturates_all_i64_boundaries_and_deletes_source() {
    let cases: &[(i64, i64, i64, &str)] = &[
        (i64::MAX - 1, 2, i64::MAX, "i64::MAX-1 + 2"),
        (i64::MIN + 1, -2, i64::MIN, "i64::MIN+1 + (-2)"),
        (1, i64::MIN, i64::MIN + 1, "1 + i64::MIN"),
        (-1, i64::MIN, i64::MIN, "-1 + i64::MIN"),
        (0, i64::MIN, i64::MIN, "0 + i64::MIN"),
        (i64::MIN, i64::MAX, -1, "i64::MIN + i64::MAX (符号交差)"),
        (i64::MAX, i64::MIN, -1, "i64::MAX + i64::MIN (符号交差)"),
        (50, -120, -70, "50 + (-120) (正→負交差)"),
        (-50, 120, 70, "-50 + 120 (負→正交差)"),
    ];
    for &(to_init, from_init, expected, label) in cases {
        let (state, _, fid_a, fid_b, _, _) = setup_annexation().await;
        sqlx::query("UPDATE factions SET points = ? WHERE id = ?")
            .bind(from_init)
            .bind(fid_a)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE factions SET points = ? WHERE id = ?")
            .bind(to_init)
            .bind(fid_b)
            .execute(&state.pool)
            .await
            .unwrap();
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let res = crate::db::annex_faction_in_tx(&mut tx, 1, fid_a, fid_b)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(res.transferred_points, from_init, "case {label}");
        let b_points: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = ?")
            .bind(fid_b)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(b_points, expected, "case {label}");
        assert_eq!(b_points.signum(), expected.signum(), "case {label}: sign");
        let typeof_pts: String = sqlx::query_scalar("SELECT typeof(points) FROM factions WHERE id = ?")
            .bind(fid_b)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(typeof_pts, "integer", "case {label}: SQLite storage class");
        let a_exists: Option<i64> = sqlx::query_scalar("SELECT id FROM factions WHERE id = ?")
            .bind(fid_a)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
        assert!(a_exists.is_none(), "case {label}: source faction must be deleted");
    }
}

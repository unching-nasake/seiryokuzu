use super::*;

#[tokio::test]
async fn cession_cancel_and_reject_cooldown_work() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a = insert_test_user(&state.pool, "cr_a", "tok_cr_a").await;
    let _b = insert_test_user(&state.pool, "cr_b", "tok_cr_b").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"),
            Json(CreateFactionPayload { name: "CRA".into(), color_id: 6, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_b"),
            Json(CreateFactionPayload { name: "CRB".into(), color_id: 7, x: Some(11), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let _fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CRA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CRB'").fetch_one(&state.pool).await.unwrap();

    // 提案して即取り下げ
    let p1_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(p1_resp.status(), StatusCode::OK);
    let p1_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(p1_resp.into_body(), usize::MAX).await.unwrap()
    ).unwrap()["id"].as_i64().unwrap();
    assert_eq!(
        cancel_cession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"), Path(p1_id)).await.status(),
        StatusCode::OK
    );

    // 取り下げ直後の再提案は 429 で拒否されること
    let after_cancel_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(after_cancel_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let after_cancel_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(after_cancel_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert!(
        after_cancel_json["error"].as_str().unwrap_or("").contains("取り下げた直後"),
        "取り下げクールダウンエラーが返るべき: {:?}",
        after_cancel_json
    );
    state.cession_cancel_cooldown.clear();

    // 再提案して今度は B が却下 -> クールダウンにより直後の再提案は 429
    let p2_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
    ).await;
    assert_eq!(p2_resp.status(), StatusCode::OK);
    let p2_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(p2_resp.into_body(), usize::MAX).await.unwrap()
    ).unwrap()["id"].as_i64().unwrap();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_b"),
            Path(p2_id), Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        ).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cr_a"),
            Json(CessionProposePayload { target_faction_id: fid_b, mode: "all".into(), spans: vec![], expected_core_count: None }),
        ).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn cession_reject_cooldown_is_scoped_by_direction_and_empty_expire_skips_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "cdc_a", "tok_cdc_a").await;
    let _b_lead = insert_test_user(&state.pool, "cdc_b", "tok_cdc_b").await;
    let addr_a: SocketAddr = "127.0.0.210:12345".parse().unwrap();
    let addr_b: SocketAddr = "127.0.0.211:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_cdc_a"),
            Json(CreateFactionPayload { name: "CDCA".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_cdc_b"),
            Json(CreateFactionPayload { name: "CDCB".into(), color_id: 2, x: Some(11), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CDCA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CDCB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 非中核マスを1マスずつ追加して部分割譲・部分要求できるようにする
    {
        let mut b = state.board.write();
        let ia = b.idx(10, 11);
        b.cells[ia].faction_id = fid_a as u16;
        b.cells[ia].color_id = 1;
        b.cells[ia].layers = 1;
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = fid_b as u16;
        b.cells[ib].color_id = 2;
        b.cells[ib].layers = 1;
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id IN (?, ?)")
        .bind(fid_a)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. A -> B の部分割譲提案を B が却下 -> 同一方向 offer は 429 だが、A -> B の割譲要求 (request) は 200 で送信可能
    let off_resp = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_cdc_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(off_resp.status(), StatusCode::OK);
    let off_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(off_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    assert_eq!(
        respond_cession(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_cdc_b"),
            Path(off_id),
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_cdc_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 10, 10]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    let req_resp = request_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_cdc_a"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK, "別方向の割譲要求は offer 却下クールダウンに阻害されないべき");
    let req_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 2. 対象領土が存在する状態で expire_if_empty: true を送ると 409 CONFLICT で削除されない
    assert_eq!(
        respond_cession(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_cdc_b"),
            Path(req_id),
            Json(CessionRespondPayload { accept: false, expire_if_empty: true, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    let still_exists: Option<i64> = sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
        .bind(req_id)
        .fetch_optional(&state.pool)
        .await
        .unwrap();
    assert!(still_exists.is_some());

    // 3. 対象領土 (11,11) が失われて 0 マスになった後、expire_if_empty: true で取消すると expired: true で削除されクールダウンなし
    {
        let mut b = state.board.write();
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = 0;
        b.cells[ib].color_id = 0;
        b.cells[ib].layers = 0;
        let cid = b.chunk_id(11, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    let exp_resp = respond_cession(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_cdc_b"),
        Path(req_id),
        Json(CessionRespondPayload { accept: false, expire_if_empty: true, confirmation_token: None, accepted_debt_floor: None }),
    )
    .await;
    assert_eq!(exp_resp.status(), StatusCode::OK);
    let exp_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(exp_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(exp_json["accepted"], false);
    assert_eq!(exp_json["expired"], true);

    // 失効取消後は B への再要求に却下クールダウンが発生しないこと（11,11 を再配置して要求）
    {
        let mut b = state.board.write();
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = fid_b as u16;
        b.cells[ib].color_id = 2;
        b.cells[ib].layers = 1;
        let cid = b.chunk_id(11, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    let req2_resp = request_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_cdc_a"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req2_resp.status(), StatusCode::OK, "失効取消後は却下クールダウンなしで再要求できるべき");
    let req2_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req2_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 4. B が通常却下した後に offer クールダウンをクリアしても request は 429、ただし B->A の offer 等別方向には影響しない
    state.cession_reject_cooldown.clear();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_cdc_b"),
            Path(req2_id),
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_cdc_a"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_cdc_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 10, 10]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK,
        "request 却下クールダウンは同一ペアの offer 送信を阻害しないべき"
    );
}

#[tokio::test]
async fn demoting_vice_leader_marks_unread_cession_notifications_read_in_db() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "dmc_al", "tok_dmc_al").await;
    let a_vice = insert_test_user(&state.pool, "dmc_av", "tok_dmc_av").await;
    let _b_lead = insert_test_user(&state.pool, "dmc_bl", "tok_dmc_bl").await;
    let addr_al: SocketAddr = "127.0.0.215:12345".parse().unwrap();
    let addr_bl: SocketAddr = "127.0.0.216:12345".parse().unwrap();
    let addr_av: SocketAddr = "127.0.0.217:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_al),
            State(state.clone()),
            auth_headers("tok_dmc_al"),
            Json(CreateFactionPayload { name: "DMCA".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_bl),
            State(state.clone()),
            auth_headers("tok_dmc_bl"),
            Json(CreateFactionPayload { name: "DMCB".into(), color_id: 2, x: Some(11), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'DMCA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let _fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'DMCB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(ConnectInfo(addr_av), State(state.clone()), auth_headers("tok_dmc_av"), Path(fid_a))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_al),
            State(state.clone()),
            auth_headers("tok_dmc_al"),
            Path((fid_a, a_vice)),
            Json(UpdatePermissionsPayload { is_vice_leader: true }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.faction_perm_cooldown.clear();

    // B から A へ割譲提案 -> A の副主に未読 cession_offer 通知が作られる
    assert_eq!(
        propose_cession(
            ConnectInfo(addr_bl),
            State(state.clone()),
            auth_headers("tok_dmc_bl"),
            Json(CessionProposePayload {
                target_faction_id: fid_a,
                mode: "all".into(),
                spans: vec![],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let before_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind = 'cession_offer' AND is_read = 0",
    )
    .bind(a_vice)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(before_unread, 1);

    // 副主解任 -> DB 上の未読要対応通知が既読化されること
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_al),
            State(state.clone()),
            auth_headers("tok_dmc_al"),
            Path((fid_a, a_vice)),
            Json(UpdatePermissionsPayload { is_vice_leader: false }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let after_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND action_kind = 'cession_offer' AND is_read = 0",
    )
    .bind(a_vice)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(after_unread, 0, "副主解任時に DB 上の未読割譲通知が既読化されるべき");
}

#[tokio::test]
async fn cession_cancel_cooldown_is_scoped_by_direction_and_empty_cancel_skips_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "ccc_a", "tok_ccc_a").await;
    let _b_lead = insert_test_user(&state.pool, "ccc_b", "tok_ccc_b").await;
    let addr_a: SocketAddr = "127.0.0.220:12345".parse().unwrap();
    let addr_b: SocketAddr = "127.0.0.221:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ccc_a"),
            Json(CreateFactionPayload { name: "CCCA".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_ccc_b"),
            Json(CreateFactionPayload { name: "CCCB".into(), color_id: 2, x: Some(11), y: Some(10), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CCCA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CCCB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 非中核マスを1マスずつ追加して部分割譲・部分要求できるようにする
    {
        let mut b = state.board.write();
        let ia = b.idx(10, 11);
        b.cells[ia].faction_id = fid_a as u16;
        b.cells[ia].color_id = 1;
        b.cells[ia].layers = 1;
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = fid_b as u16;
        b.cells[ib].color_id = 2;
        b.cells[ib].layers = 1;
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id IN (?, ?)")
        .bind(fid_a)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. A -> B の offer を取り下げた直後: A -> B の offer は 429 だが、A -> B の request と B -> A の offer は 200
    let off_resp = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ccc_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(off_resp.status(), StatusCode::OK);
    let off_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(off_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ccc_a"),
            Path(off_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ccc_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 10, 10]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        request_cession(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ccc_a"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK,
        "offer 取り下げクールダウンは同ペアの request を阻害しないべき"
    );
    let ba_resp = propose_cession(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_ccc_b"),
        Json(CessionProposePayload {
            target_faction_id: fid_a,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(
        ba_resp.status(),
        StatusCode::OK,
        "offer 取り下げクールダウンは逆方向 B->A を阻害しないべき"
    );
    let ba_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ba_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 2. 対象領土が 0 マスになってから取り下げた場合はクールダウンが付かず即再送信できること
    {
        let mut b = state.board.write();
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = 0;
        b.cells[ib].color_id = 0;
        b.cells[ib].layers = 0;
        let cid = b.chunk_id(11, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_ccc_b"),
            Path(ba_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let mut b = state.board.write();
        let ib = b.idx(11, 11);
        b.cells[ib].faction_id = fid_b as u16;
        b.cells[ib].color_id = 2;
        b.cells[ib].layers = 1;
        let cid = b.chunk_id(11, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    assert_eq!(
        propose_cession(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_ccc_b"),
            Json(CessionProposePayload {
                target_faction_id: fid_a,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK,
        "0マス失効状態の取り下げではクールダウンが発生しないべき"
    );

    // 3. clear_faction_cooldowns で cession_cancel_cooldown も掃除されること
    assert!(!state.cession_cancel_cooldown.is_empty());
    state.clear_faction_cooldowns(fid_a);
    assert!(
        state.cession_cancel_cooldown.is_empty(),
        "clear_faction_cooldowns 後に cession_cancel_cooldown が空になるべき"
    );
}

#[tokio::test]
async fn cession_auto_cancels_when_all_target_cells_lost_and_notifies_officers_only() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now_str = crate::db::now_rfc3339();
    let addr_a: SocketAddr = "127.0.0.1:23101".parse().unwrap();
    let addr_b: SocketAddr = "127.0.0.1:23102".parse().unwrap();

    // 勢力A（主・副主・一般）、勢力B（主・副主・一般）、勢力C（主）を作成
    let mut uids = Vec::new();
    for name in ["ca_a_lead", "ca_a_vice", "ca_a_mem", "ca_b_lead", "ca_b_vice", "ca_b_mem", "ca_c_lead"] {
        let uid = sqlx::query(
            "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'h', 500, 0, ?)",
        )
        .bind(name)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        uids.push(uid);
    }
    let (a_lead, a_vice, a_mem, b_lead, b_vice, b_mem, c_lead) =
        (uids[0], uids[1], uids[2], uids[3], uids[4], uids[5], uids[6]);

    let fid_a = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, '勢力A', 1, ?, 3, 1, ?)",
    )
    .bind(a_lead)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let fid_b = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, '勢力B', 2, ?, 2, 1, ?)",
    )
    .bind(b_lead)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let fid_c = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, '勢力C', 3, ?, 2, 1, ?)",
    )
    .bind(c_lead)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    for &(fid, uid, is_vice) in &[
        (fid_a, a_lead, 0),
        (fid_a, a_vice, 1),
        (fid_a, a_mem, 0),
        (fid_b, b_lead, 0),
        (fid_b, b_vice, 1),
        (fid_b, b_mem, 0),
        (fid_c, c_lead, 0),
    ] {
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, ?, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(is_vice)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // A と C を戦争状態にする
    let (wa, wb) = crate::db::war_pair(fid_a as u16, fid_c as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(wa)
        .bind(wb)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    // 盤面配置: A=(10,10)中核 + (11,10),(12,10)非中核、B=(13,10)中核 + (14,10)、C=(11,11)中核 + (12,11)
    {
        let mut b = state.board.write();
        for &(x, y, fid, color, core) in &[
            (10usize, 10usize, fid_a as u16, 1u8, true),
            (11, 10, fid_a as u16, 1, false),
            (12, 10, fid_a as u16, 1, false),
            (13, 10, fid_b as u16, 2, true),
            (14, 10, fid_b as u16, 2, false),
            (11, 11, fid_c as u16, 3, true),
            (12, 11, fid_c as u16, 3, false),
        ] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = color;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(core);
            let cid = b.chunk_id(x, y);
            b.mark_index_dirty_ids(&[cid]);
        }
    }

    let exp = Utc::now().timestamp() + 3600;
    insert_cession_session(&state, "tok_ca_a", a_lead, exp).await;
    insert_cession_session(&state, "tok_ca_b", b_lead, exp).await;

    state.empty_cession_seasons.insert(fid_a as u16, state.current_season_id());
    // A -> B へ2マス (11,10)-(12,10) の部分割譲提案を作成
    let prop_resp = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ca_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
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

    assert!(!state.empty_cession_seasons.contains_key(&(fid_a as u16)));
    // WS 受信チャンネルを登録（両勢力の主・副主・一般）
    let (tx_al, mut rx_al) = tokio::sync::mpsc::channel(16);
    let (tx_am, mut rx_am) = tokio::sync::mpsc::channel(16);
    let (tx_bl, mut rx_bl) = tokio::sync::mpsc::channel(16);
    let _c1 = state.register_ws_user_sender(a_lead, "tok_al".into(), tx_al);
    let _c2 = state.register_ws_user_sender(a_mem, "tok_am".into(), tx_am);
    let _c3 = state.register_ws_user_sender(b_lead, "tok_bl".into(), tx_bl);

    // 1. C が1マス目 (11,10) を奪取 -> まだ (12,10) が残っているので自動解消されない
    let res1 = crate::ws::process_cell_action_for_user(
        &state,
        "127.0.0.1",
        c_lead,
        crate::protocol::ClientActionMsg {
            x: 11,
            y: 10,
            mode: crate::board::ActionMode::Paint,
            color_id: 3,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res1[1], crate::protocol::STATUS_OK);
    let still_exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
            .bind(prop_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(still_exists.is_some(), "対象マスが1マス残っている時点では自動解消されないべき");

    // 2. C が残りの (12,10) も奪取 -> 対象マスがすべて他勢力になったため自動解消される
    let res2 = crate::ws::process_cell_action_for_user(
        &state,
        "127.0.0.1",
        c_lead,
        crate::protocol::ClientActionMsg {
            x: 12,
            y: 10,
            mode: crate::board::ActionMode::Paint,
            color_id: 3,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res2[1], crate::protocol::STATUS_OK);

    // DB と /api/diplomacy の提案一覧から消えていること
    let gone: Option<i64> =
        sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
            .bind(prop_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(gone.is_none(), "全対象マス喪失後は提案がDBから削除されるべき");

    let dip_resp = get_diplomacy(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_ca_b"),
    )
    .await;
    assert_eq!(dip_resp.status(), StatusCode::OK);
    let dip_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(dip_json["cession_proposals"].as_array().unwrap().len(), 0);

    // 両勢力の全メンバーに cession_cancelled (auto_cancelled: true) WS イベントが届くこと
    for (label, rx) in [("a_lead", &mut rx_al), ("a_mem", &mut rx_am), ("b_lead", &mut rx_bl)] {
        let mut saw = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if ev["type"] == "cession_cancelled" && ev["proposal_id"] == prop_id {
                    assert_eq!(ev["auto_cancelled"], true);
                    assert_eq!(ev["expired"], true);
                    assert_eq!(ev["reason"], "all_territory_lost");
                    saw = true;
                }
            }
        }
        assert!(saw, "{} に cession_cancelled イベントが届くべき", label);
    }

    // user_notifications は両勢力の権限持ち（主・副主）のみに作成され、一般メンバーには作成されないこと
    for &(uid, expected_cnt, label) in &[
        (a_lead, 1i64, "a_lead"),
        (a_vice, 1, "a_vice"),
        (a_mem, 0, "a_mem"),
        (b_lead, 1, "b_lead"),
        (b_vice, 1, "b_vice"),
        (b_mem, 0, "b_mem"),
    ] {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND kind = 'cession' AND title = '割譲提案自動解消'",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(cnt, expected_cnt, "{} の自動解消通知件数が期待と一致するべき", label);
    }

    // B の権限持ち宛ての未読 cession_offer 通知が既読化されていること
    let unread_offer: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(prop_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_offer, 0);

    // クールダウンが付与されていないこと
    assert!(state.cession_cancel_cooldown.is_empty());
    assert!(state.cession_reject_cooldown.is_empty());
}

#[tokio::test]
async fn cession_auto_cancels_when_overlapping_cession_accept_takes_all_target_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now_str = crate::db::now_rfc3339();
    let addr_a: SocketAddr = "127.0.0.1:23111".parse().unwrap();
    let addr_b: SocketAddr = "127.0.0.1:23112".parse().unwrap();

    let mut uids = Vec::new();
    for name in ["ov_a", "ov_b", "ov_c"] {
        let uid = sqlx::query(
            "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'h', 100, 0, ?)",
        )
        .bind(name)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        uids.push(uid);
    }
    let (ua, ub, uc) = (uids[0], uids[1], uids[2]);
    let mut fids = Vec::new();
    for (i, &(name, uid)) in [("勢力A", ua), ("勢力B", ub), ("勢力C", uc)].iter().enumerate() {
        let fid = sqlx::query(
            "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, ?, ?, ?, 2, 1, ?)",
        )
        .bind(name)
        .bind((i + 1) as i64)
        .bind(uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
        fids.push(fid);
    }
    let (fid_a, fid_b, fid_c) = (fids[0], fids[1], fids[2]);

    // A=(5,5)中核 + (10,10)中核 + (11,10)非中核、B=(12,10)中核、C=(11,11)中核（C の AP は (11,10) 1マス分だけにする）
    sqlx::query("UPDATE users SET ap = 10 WHERE id = ?")
        .bind(uc)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        for &(x, y, fid, color, core) in &[
            (5usize, 5usize, fid_a as u16, 1u8, true),
            (10, 10, fid_a as u16, 1, true),
            (11, 10, fid_a as u16, 1, false),
            (12, 10, fid_b as u16, 2, true),
            (11, 11, fid_c as u16, 3, true),
        ] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = color;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(core);
            let cid = b.chunk_id(x, y);
            b.mark_index_dirty_ids(&[cid]);
        }
    }
    let exp = Utc::now().timestamp() + 3600;
    insert_cession_session(&state, "tok_ov_a", ua, exp).await;
    insert_cession_session(&state, "tok_ov_b", ub, exp).await;

    // A -> B と A -> C の両方に同じ (11,10) の部分割譲提案を作成
    let resp_ab = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ov_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(resp_ab.status(), StatusCode::OK);
    let id_ab = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(resp_ab.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    let resp_ac = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ov_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_c,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(resp_ac.status(), StatusCode::OK);
    let id_ac = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(resp_ac.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // B が承認 -> A -> C の提案は対象マス (11,10) がすべて失われたため自動解消される
    let acc = respond_cession(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_ov_b"),
        Path(id_ab),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(acc.status(), StatusCode::OK);

    let ac_exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
            .bind(id_ac)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(ac_exists.is_none(), "重複マス割譲承認により対象全喪失した別提案が自動解消されるべき");

    for uid in [ua, uc] {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND kind = 'cession' AND title = '割譲提案自動解消'",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(cnt, 1);
    }
}

#[tokio::test]
async fn cession_auto_cancels_on_tick_auto_paint_loss() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now_str = crate::db::now_rfc3339();
    let addr_a: SocketAddr = "127.0.0.1:23121".parse().unwrap();

    let mut uids = Vec::new();
    for name in ["tk_a", "tk_b", "tk_c"] {
        let uid = sqlx::query(
            "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'h', 200, 0, ?)",
        )
        .bind(name)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        uids.push(uid);
    }
    let (ua, ub, uc) = (uids[0], uids[1], uids[2]);
    let mut fids = Vec::new();
    for (i, &(name, uid)) in [("勢力A", ua), ("勢力B", ub), ("勢力C", uc)].iter().enumerate() {
        let fid = sqlx::query(
            "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, ?, ?, ?, 2, 1, ?)",
        )
        .bind(name)
        .bind((i + 1) as i64)
        .bind(uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
        fids.push(fid);
    }
    let (fid_a, fid_b, fid_c) = (fids[0], fids[1], fids[2]);

    // A と C を戦争状態にし、C の自動塗りで (11,10) を狙わせる
    let (wa, wb) = crate::db::war_pair(fid_a as u16, fid_c as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(wa)
        .bind(wb)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE users SET auto_paint_enabled = 1, auto_paint_ap_mode = 'ratio', auto_paint_pct = 100, auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ?, auto_paint_targets = '{\"rects\":[],\"cells\":[{\"x\":11,\"y\":10}]}' WHERE id = ?",
    )
    .bind(fid_a)
    .bind(uc)
    .execute(&state.pool)
    .await
    .unwrap();

    // A=(5,5)中核 + (10,10)中核 + (11,10)非中核、B=(12,10)中核、C=(11,11)中核（C の AP は (11,10) 1マス分だけにする）
    sqlx::query("UPDATE users SET ap = 10 WHERE id = ?")
        .bind(uc)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        for &(x, y, fid, color, core) in &[
            (5usize, 5usize, fid_a as u16, 1u8, true),
            (10, 10, fid_a as u16, 1, true),
            (11, 10, fid_a as u16, 1, false),
            (12, 10, fid_b as u16, 2, true),
            (11, 11, fid_c as u16, 3, true),
        ] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = color;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(core);
            let cid = b.chunk_id(x, y);
            b.mark_index_dirty_ids(&[cid]);
        }
    }
    let exp = Utc::now().timestamp() + 3600;
    insert_cession_session(&state, "tok_tk_a", ua, exp).await;

    let prop_resp = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_tk_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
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

    // ティック実行 -> C の自動塗りで (11,10) が奪取され、A -> B 提案が自動解消される
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(
        state.board.read().cells[state.board.read().idx(11, 10)].faction_id,
        fid_c as u16,
        "自動塗りで対象マス (11,10) が C に奪取されるべき"
    );
    let prop_exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
            .bind(prop_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(prop_exists.is_none(), "ティック自動塗りによる全対象マス喪失で自動解消されるべき");

    for uid in [ua, ub] {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND kind = 'cession' AND title = '割譲提案自動解消'",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(cnt, 1);
    }
}

#[tokio::test]
async fn cession_auto_cancels_when_secession_takes_all_target_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now_str = crate::db::now_rfc3339();
    let addr_a: SocketAddr = "127.0.0.1:23131".parse().unwrap();
    let addr_r: SocketAddr = "127.0.0.1:23132".parse().unwrap();

    let mut uids = Vec::new();
    for name in ["cs_a_lead", "cs_a_vice", "cs_a_rebel", "cs_a_mem", "cs_b_lead", "cs_b_vice", "cs_b_mem"] {
        let uid = sqlx::query(
            "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES (?, 'h', 500, 0, ?)",
        )
        .bind(name)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        uids.push(uid);
    }
    let (a_lead, a_vice, a_rebel, a_mem, b_lead, b_vice, b_mem) = (
        uids[0], uids[1], uids[2], uids[3], uids[4], uids[5], uids[6],
    );

    let fid_a = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, '勢力A', 1, ?, 3, 1, ?)",
    )
    .bind(a_lead)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let fid_b = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, '勢力B', 2, ?, 1, 1, ?)",
    )
    .bind(b_lead)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    for &(fid, uid, is_vice) in &[
        (fid_a, a_lead, 0),
        (fid_a, a_vice, 1),
        (fid_a, a_rebel, 1),
        (fid_a, a_mem, 0),
        (fid_b, b_lead, 0),
        (fid_b, b_vice, 1),
        (fid_b, b_mem, 0),
    ] {
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, ?, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(is_vice)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 盤面配置: A=(10,10)中核(a_lead) + (11,10)非中核(a_lead) + (12,10)非中核(a_rebel), B=(13,10)中核(b_lead)
    {
        let mut b = state.board.write();
        for &(x, y, fid, color, core, painter) in &[
            (10usize, 10usize, fid_a as u16, 1u8, true, a_lead as u32),
            (11, 10, fid_a as u16, 1, false, a_lead as u32),
            (12, 10, fid_a as u16, 1, false, a_rebel as u32),
            (13, 10, fid_b as u16, 2, true, b_lead as u32),
        ] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid;
            b.cells[idx].color_id = color;
            b.cells[idx].layers = 2;
            b.cells[idx].set_core(core);
            b.set_painter_in_place(x, y, painter);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();

    let exp = Utc::now().timestamp() + 3600;
    insert_cession_session(&state, "tok_cs_a", a_lead, exp).await;
    insert_cession_session(&state, "tok_cs_r", a_rebel, exp).await;

    // A -> B へ (12,10) の部分割譲提案を作成
    let prop_resp = propose_cession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_cs_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 12, 12]],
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

    // WS 受信チャンネルを登録（残存A主・A副主・独立本人・B主）
    let (tx_al, mut rx_al) = tokio::sync::mpsc::channel(16);
    let (tx_ar, mut rx_ar) = tokio::sync::mpsc::channel(16);
    let (tx_bl, mut rx_bl) = tokio::sync::mpsc::channel(16);
    let _c1 = state.register_ws_user_sender(a_lead, "tok_cs_al".into(), tx_al);
    let _c2 = state.register_ws_user_sender(a_rebel, "tok_cs_ar".into(), tx_ar);
    let _c3 = state.register_ws_user_sender(b_lead, "tok_cs_bl".into(), tx_bl);

    // A の副主 a_rebel が分離独立 -> (12,10) が新勢力へ移り、A -> B 提案の対象マスが全喪失して自動解消される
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
    let prev = state.board.read().preview_secession(fid_a as u16, a_rebel as u32, min_pct, max_pct);
    let confirm_tok = crate::api::secession::secession_confirmation_token(
        "tok_cs_r",
        state.current_season_id(),
        a_rebel,
        fid_a,
        min_pct,
        max_pct,
        prev.estimated_min_secede_cells,
        prev.estimated_max_secede_cells,
    );
    let sec_resp = secede_from_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_cs_r"),
        Path(fid_a),
        Json(SecedePayload {
            name: "新独立勢力".into(),
            expected_ap_cost: Some(0),
            color_id: 18,
            confirmation_token: Some(confirm_tok),
        }),
    )
    .await;
    assert_eq!(sec_resp.status(), StatusCode::CREATED);

    let gone: Option<i64> =
        sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
            .bind(prop_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(gone.is_none(), "分離独立により対象全喪失した提案がDBから削除されるべき");

    // 残存メンバー(A・B)には WS cession_cancelled が届き、離脱した独立本人には届かないこと
    for (label, rx, should_receive) in [
        ("a_lead", &mut rx_al, true),
        ("b_lead", &mut rx_bl, true),
        ("a_rebel", &mut rx_ar, false),
    ] {
        let mut saw = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if ev["type"] == "cession_cancelled" && ev["proposal_id"] == prop_id {
                    assert_eq!(ev["auto_cancelled"], true);
                    saw = true;
                }
            }
        }
        assert_eq!(saw, should_receive, "{} の WS cession_cancelled 受信期待が一致するべき", label);
    }

    // 自動解消通知はA残存役員とB役員のみに作成され、独立した元副主本人や一般メンバーには作成されないこと
    for &(uid, expected_cnt, label) in &[
        (a_lead, 1i64, "a_lead"),
        (a_vice, 1, "a_vice"),
        (a_rebel, 0, "a_rebel"),
        (a_mem, 0, "a_mem"),
        (b_lead, 1, "b_lead"),
        (b_vice, 1, "b_vice"),
        (b_mem, 0, "b_mem"),
    ] {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND kind = 'cession' AND title = '割譲提案自動解消'",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(cnt, expected_cnt, "{} の自動解消通知件数が期待と一致するべき", label);
    }

    let unread_offer: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(prop_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_offer, 0);
}

#[tokio::test]
async fn cession_respond_commits_notifications_atomically_and_recovers_on_retry() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let addr: SocketAddr = "127.0.0.1:41052".parse().unwrap();
    let uid_a = insert_test_user(&state.pool, "c4_u_a", "tok_c4_a").await;
    let uid_b = insert_test_user(&state.pool, "c4_u_b", "tok_c4_b").await;
    let uid_c = insert_test_user(&state.pool, "c4_u_c", "tok_c4_c").await;
    for (tok, name, cid, x, y) in [
        ("tok_c4_a", "A4", 1, 10, 10),
        ("tok_c4_b", "B4", 2, 12, 10),
        ("tok_c4_c", "C4", 3, 11, 9),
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
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'A4'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'B4'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'C4'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A: (10,10)=中核, (11,10)=通常 / B: (12,10)=中核 / C: (11,9)=中核
    {
        let mut board = state.board.write();
        let idx = board.idx(11, 10);
        board.cells[idx].faction_id = fid_a as u16;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(false);
        let cids: Vec<usize> = (0..board.total_chunks).collect();
        board.mark_index_dirty_ids(&cids);
    }

    // 却下経路: 通知履歴挿入失敗時はTXごとロールバックされ、再試行後に重複なくオフライン相手へ1件残る
    let prop_rej = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: Some(0),
        }),
    )
    .await;
    assert_eq!(prop_rej.status(), StatusCode::OK);
    let rej_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_rej.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    sqlx::query(
        "CREATE TRIGGER fail_notif_insert BEFORE INSERT ON user_notifications \
         BEGIN SELECT RAISE(ABORT, 'injected_failure'); END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let fail_rej = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_b"),
        Path(rej_id),
        Json(CessionRespondPayload {
            accept: false,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(fail_rej.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let still_exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE id = ?")
            .bind(rej_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(still_exists, 1);

    sqlx::query("DROP TRIGGER fail_notif_insert")
        .execute(&state.pool)
        .await
        .unwrap();
    let ok_rej = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_b"),
        Path(rej_id),
        Json(CessionRespondPayload {
            accept: false,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(ok_rej.status(), StatusCode::OK);

    // 操作者 B には却下通知を作らず、相手 A にちょうど1件残る
    let a_rej_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '割譲却下'",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let b_rej_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '割譲却下'",
    )
    .bind(uid_b)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(a_rej_cnt, 1);
    assert_eq!(b_rej_cnt, 0);

    // 承認＋第三提案自動解消経路: 通知履歴挿入失敗時は盤面・提案ともロールバックされ、再試行で1回だけ記録される
    state.cession_reject_cooldown.clear();
    state.cession_send_limiter.clear();
    state.cession_eval_limiter.clear();
    let prop_ab = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: Some(0),
        }),
    )
    .await;
    assert_eq!(prop_ab.status(), StatusCode::OK);
    let ab_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_ab.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    let prop_ac = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_c,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: Some(0),
        }),
    )
    .await;
    assert_eq!(prop_ac.status(), StatusCode::OK);

    sqlx::query(
        "CREATE TRIGGER fail_notif_insert BEFORE INSERT ON user_notifications \
         BEGIN SELECT RAISE(ABORT, 'injected_failure'); END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let fail_acc = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_b"),
        Path(ab_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(fail_acc.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // 両提案とも残り、盤面の領有も未変更
    let remain_props: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remain_props, 2);
    {
        let b = state.board.read();
        let idx = b.idx(11, 10);
        assert_eq!(b.cells[idx].faction_id, fid_a as u16);
    }

    sqlx::query("DROP TRIGGER fail_notif_insert")
        .execute(&state.pool)
        .await
        .unwrap();
    let ok_acc = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c4_b"),
        Path(ab_id),
        Json(CessionRespondPayload {
            accept: true,
            expire_if_empty: false,
            confirmation_token: None,
            accepted_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(ok_acc.status(), StatusCode::OK);

    // A・B の成立通知（Bは既読、Aは未読）と、第三提案 A-C の自動解消通知（A・C 権限者）が各1件だけ残る
    let a_acc_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '領土割譲成立' AND is_read = 0",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let b_acc_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '領土割譲成立' AND is_read = 1",
    )
    .bind(uid_b)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let c_cancel_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND kind = 'cession' AND title LIKE '%自動%'",
    )
    .bind(uid_c)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(a_acc_cnt, 1);
    assert_eq!(b_acc_cnt, 1);
    assert_eq!(c_cancel_cnt, 1);
}

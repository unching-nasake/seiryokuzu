use super::*;

#[tokio::test]
async fn cession_negotiation_is_private_to_parties_only() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a = insert_test_user(&state.pool, "pv_a", "tok_pv_a").await;
    let _b = insert_test_user(&state.pool, "pv_b", "tok_pv_b").await;
    let _c = insert_test_user(&state.pool, "pv_c", "tok_pv_c").await;
    let _solo = insert_test_user(&state.pool, "pv_solo", "tok_pv_solo").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for (tok, name, cid, x) in [
        ("tok_pv_a", "PrivA", 1, 10),
        ("tok_pv_b", "PrivB", 2, 11),
        ("tok_pv_c", "PrivC", 3, 70),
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
                    y: Some(10),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'PrivB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A -> B へ併合提案を送信
    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pv_a"),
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

    // 1. GET /api/diplomacy: 当事者 A/B には見え、未認証・無所属・第三者 C には空配列
    for (headers, expected_len) in [
        (HeaderMap::new(), 0usize),
        (auth_headers("tok_pv_solo"), 0usize),
        (auth_headers("tok_pv_c"), 0usize),
        (auth_headers("tok_pv_a"), 1usize),
        (auth_headers("tok_pv_b"), 1usize),
    ] {
        let dip_resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), headers).await;
        assert_eq!(dip_resp.status(), StatusCode::OK);
        let dip_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(dip_resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(
            dip_json["cession_proposals"].as_array().unwrap().len(),
            expected_len
        );
    }

    // 2. GET /api/diplomacy/cession/{id}: 未認証=401, 無所属/第三者=403, 当事者A/B=200
    assert_eq!(
        get_cession_proposal(ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(prop_id))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get_cession_proposal(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_solo"),
            Path(prop_id)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get_cession_proposal(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_c"),
            Path(prop_id)
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get_cession_proposal(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_a"),
            Path(prop_id)
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        get_cession_proposal(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_b"),
            Path(prop_id)
        )
        .await
        .status(),
        StatusCode::OK
    );


    // 唯一の接続を占有して認証待ちの間に盤面を進める。
    let conn = state.pool.acquire().await.unwrap();
    let read = get_cession_proposal(ConnectInfo(addr), State(state.clone()), auth_headers("tok_pv_a"), Path(prop_id));
    tokio::pin!(read);
    assert!(futures_util::poll!(&mut read).is_pending());
    {
        let _board = state.board.write();
        state.bump_board_version_n(1);
    }
    drop(conn);
    assert_eq!(read.await.status(), StatusCode::CONFLICT);

    // 3. B が却下 -> A が再提案して取り下げ
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_b"),
            Path(prop_id),
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.cession_reject_cooldown.clear();
    let prop2_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pv_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(prop2_resp.status(), StatusCode::OK);
    let prop2_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop2_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pv_a"),
            Path(prop2_id),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 4. 行動ログ: 提案・却下・取り下げログは A/B 双方には見え、未認証・第三者 C には見えないこと
    let logs_query = || {
        axum::extract::Query(LogsQuery {
            category: Some("diplomacy".into()),
            limit: Some(20),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        })
    };
    for (headers, expected_cnt) in [
        (HeaderMap::new(), 0usize),
        (auth_headers("tok_pv_c"), 0usize),
        (auth_headers("tok_pv_a"), 4usize),
        (auth_headers("tok_pv_b"), 4usize),
    ] {
        let logs_resp = get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            headers,
            logs_query(),
        )
        .await;
        assert_eq!(logs_resp.status(), StatusCode::OK);
        let logs_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(logs_resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap();
        assert_eq!(logs_json["logs"].as_array().unwrap().len(), expected_cnt);
    }
}

#[tokio::test]
async fn leave_and_kick_clear_painter_records_from_board_db_cell_api_rankings_and_secession() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(params.width, params.width, &vec![1u8; params.width * params.width]);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "lk_leader", "tok_lk_l").await;
    let leaver = insert_test_user(&state.pool, "lk_leaver", "tok_lk_v").await;
    let kicked = insert_test_user(&state.pool, "lk_kicked", "tok_lk_k").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_lk_l"),
        Json(CreateFactionPayload {
            name: "記録消去藩".into(),
            color_id: 5,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let create_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let fid = create_json["id"].as_i64().unwrap();

    for tok in ["tok_lk_v", "tok_lk_k"] {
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

    // leaver に (11,10), kicked に (12,10) の塗り記録を付与し DB へ保存
    {
        let mut b = state.board.write();
        for (x, y, painter) in [(11usize, 10usize, leaver as u32), (12, 10, kicked as u32)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid as u16;
            b.cells[idx].color_id = 5;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, y, painter);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 3 WHERE id = ?")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 事前にプレイヤーランキングを取得してキャッシュを温め、3人全員含まれることを確認
    let rank_before_resp = get_player_rankings(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(rank_before_resp.status(), StatusCode::OK);
    let rank_before: Vec<serde_json::Value> = serde_json::from_slice(
        &axum::body::to_bytes(rank_before_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rank_before.len(), 3);

    // 1. leaver が脱退すると、メモリ・DB・セルAPI・ランキング・再加入後の分離独立から記録が消去される
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_lk_v"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let b = state.board.read();
        assert_eq!(b.painter_at(10, 10), leader as u32);
        assert_eq!(b.painter_at(11, 10), 0);
        assert_eq!(b.painter_at(12, 10), kicked as u32);
    }
    let (db_board_after_leave, _) =
        crate::db::load_existing_board_only(&state.pool, 1)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(db_board_after_leave.painter_at(11, 10), 0);
    assert_eq!(db_board_after_leave.painter_at(12, 10), kicked as u32);

    let cell_leaver_resp = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 11, y: 10 }),
    )
    .await;
    let cell_leaver_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(cell_leaver_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(cell_leaver_json["painter_user_id"].is_null());
    assert!(cell_leaver_json["painter_username"].is_null());

    let rank_after_leave_resp = get_player_rankings(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    let rank_after_leave: Vec<serde_json::Value> = serde_json::from_slice(
        &axum::body::to_bytes(rank_after_leave_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rank_after_leave.len(), 2);
    assert!(rank_after_leave.iter().all(|e| e["user_id"] != leaver));

    // 同一勢力へ再加入しても過去の塗り記録で分離独立できないこと
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_lk_v"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let preview_resp = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_lk_v"),
        Path(fid),
    )
    .await;
    assert_eq!(preview_resp.status(), StatusCode::OK);
    let preview_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(preview_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(preview_json["secedable_cells"], 0);
    assert_eq!(preview_json["can_secede"], false);

    // 2. kicked が追放されると、メモリ・DB・セルAPI・ランキングから記録が消去される
    assert_eq!(
        kick_member(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_lk_l"),
            Path(fid),
            kick_payload(&state.pool, fid, kicked).await,
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let b = state.board.read();
        assert_eq!(b.painter_at(10, 10), leader as u32);
        assert_eq!(b.painter_at(12, 10), 0);
    }
    let (db_board_after_kick, _) =
        crate::db::load_existing_board_only(&state.pool, 1)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(db_board_after_kick.painter_at(12, 10), 0);

    let cell_kicked_resp = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 10 }),
    )
    .await;
    let cell_kicked_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(cell_kicked_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(cell_kicked_json["painter_user_id"].is_null());
    assert!(cell_kicked_json["painter_username"].is_null());

    let rank_after_kick_resp = get_player_rankings(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    let rank_after_kick: Vec<serde_json::Value> = serde_json::from_slice(
        &axum::body::to_bytes(rank_after_kick_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rank_after_kick.len(), 1);
    assert_eq!(rank_after_kick[0]["user_id"], leader);
}

#[tokio::test]
async fn cession_request_partial_accept_reject_cancel_and_limits() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_leader = insert_test_user(&state.pool, "creq_al", "tok_creq_al").await;
    let a_vice = insert_test_user(&state.pool, "creq_av", "tok_creq_av").await;
    let _a_plain = insert_test_user(&state.pool, "creq_ap", "tok_creq_ap").await;
    let b_leader = insert_test_user(&state.pool, "creq_bl", "tok_creq_bl").await;
    let b_vice = insert_test_user(&state.pool, "creq_bv", "tok_creq_bv").await;
    let c_leader = insert_test_user(&state.pool, "creq_cl", "tok_creq_cl").await;
    let setup_addr: SocketAddr = "127.0.0.10:12345".parse().unwrap();
    let addr: SocketAddr = "127.0.0.11:12345".parse().unwrap();

    // A(10,10): 要求元(受取側)、B(12,11): 要求先(割譲元)、C(50,50): 非隣接
    for (tok, name, cid, x, y) in [
        ("tok_creq_al", "ReqA", 1, 10, 10),
        ("tok_creq_bl", "ReqB", 2, 12, 11),
        ("tok_creq_cl", "ReqC", 3, 50, 50),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(setup_addr),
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
    let fid_c: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(c_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for (tok, fid) in [("tok_creq_av", fid_a), ("tok_creq_ap", fid_a), ("tok_creq_bv", fid_b)] {
        assert_eq!(
            join_faction(ConnectInfo(setup_addr), State(state.clone()), auth_headers(tok), Path(fid))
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

    // A に (11,10) を追加して B(12,11) と斜め隣接させる。B には (12,11)中核 に加え (11,11)中核2層、(12,12)通常1層、(13,11)通常1層を追加
    {
        let mut b = state.board.write();
        let a_idx = b.idx(11, 10);
        b.cells[a_idx].faction_id = fid_a as u16;
        b.cells[a_idx].color_id = 1;
        b.cells[a_idx].layers = 1;
        for (x, y, layers, core) in [
            (11usize, 11usize, 2u8, true),
            (12, 12, 1, false),
            (13, 11, 1, false),
        ] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid_b as u16;
            b.cells[idx].color_id = 2;
            b.cells[idx].layers = layers;
            b.cells[idx].set_core(core);
        }
        let c_idx = b.idx(51, 50);
        b.cells[c_idx].faction_id = fid_c as u16;
        b.cells[c_idx].color_id = 3;
        b.cells[c_idx].layers = 1;
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 2, core_count = 1 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET territory_count = 4, core_count = 2 WHERE id = ?")
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET territory_count = 2, core_count = 1 WHERE id = ?")
        .bind(fid_c)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 一般メンバーの割譲要求は 403、非隣接 C への部分/全領土要求は 400
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_ap"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Json(CessionRequestPayload {
                from_faction_id: fid_c,
                mode: "partial".into(),
                spans: vec![[50, 51, 51]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Json(CessionRequestPayload {
                from_faction_id: fid_c,
                mode: "all".into(),
                spans: vec![],
                agreed_debt_floor: Some(0),
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 2. 部分要求で B の中核全2マス ((11,11), (12,11)) を指定すると 400、全領土指定は 409
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 12]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 13], [12, 12, 12]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 3. A 副主が B の (11,11)中核 と (12,12)通常 の部分割譲を要求 -> 200
    let req_resp = request_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_creq_av"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11], [12, 12, 12]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);
    let req_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(req_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let req_id = req_json["id"].as_i64().unwrap();
    assert_eq!(req_json["direction"], "request");
    assert_eq!(req_json["cell_count"], 2);
    assert_eq!(req_json["core_count"], 1);

    // 重複要求は 409、同じ (from=B, to=A) でも B->A の割譲提案 (offer) は共存可能
    assert_eq!(
        request_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_bl"),
            Json(CessionProposePayload {
                target_faction_id: fid_a,
                mode: "partial".into(),
                spans: vec![[11, 11, 11]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // B 側の勢力主・副主に要対応通知が生成されていること
    let b_notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id IN (?, ?) AND action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(b_leader)
    .bind(b_vice)
    .bind(req_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_notif_cnt, 2);

    // 外交一覧・詳細 API に direction = "request" が返ること
    let dip_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_creq_bl"))
                .await
                .into_body(),
            usize::MAX,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let listed = dip_json["cession_proposals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_i64() == Some(req_id))
        .unwrap();
    assert_eq!(listed["direction"], "request");
    assert_eq!(listed["from_faction_id"], fid_b);
    assert_eq!(listed["to_faction_id"], fid_a);

    // 要求元(A)は respond_cession できない (403)
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_creq_al"),
            Path(req_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 4. B 副主が却下 -> 200 OK、通知既読化、A->B 却下クールダウンで再要求 429
    let addr2: SocketAddr = "127.0.0.2:12345".parse().unwrap();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_bv"),
            Path(req_id),
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let b_unread_after_rej: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id IN (?, ?) AND action_kind = 'cession_offer' AND action_target_id = ? AND is_read = 0",
    )
    .bind(b_leader)
    .bind(b_vice)
    .bind(req_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_unread_after_rej, 0);
    let rej_cd_resp = request_cession(
        ConnectInfo(addr2),
        State(state.clone()),
        auth_headers("tok_creq_al"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(rej_cd_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let rej_cd_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rej_cd_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        rej_cd_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("割譲要求が却下された直後"),
        "却下クールダウンエラーが返るべき: {:?}",
        rej_cd_json
    );

    // 5. クールダウン解除後に再要求 -> A 副主による取り下げ (cancel_cession)
    state.cession_reject_cooldown.clear();
    let req2_resp = request_cession(
        ConnectInfo(addr2),
        State(state.clone()),
        auth_headers("tok_creq_av"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req2_resp.status(), StatusCode::OK);
    let req2_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req2_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    // 相手側(B)は取り下げ不可 (403)
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_bl"),
            Path(req2_id),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr2),
            State(state.clone()),
            auth_headers("tok_creq_av"),
            Path(req2_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let after_cancel_req_resp = request_cession(
        ConnectInfo(addr2),
        State(state.clone()),
        auth_headers("tok_creq_av"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(after_cancel_req_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let after_cancel_req_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(after_cancel_req_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        after_cancel_req_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("割譲要求を取り下げた直後"),
        "要求取り下げクールダウンエラーが返るべき: {:?}",
        after_cancel_req_json
    );
    state.cession_cancel_cooldown.clear();

    // 6. 再要求して B 副主が承認 -> 領土移転・非中核化・公開ログ・成立クールダウン
    let addr3: SocketAddr = "127.0.0.3:12345".parse().unwrap();
    let req3_resp = request_cession(
        ConnectInfo(addr3),
        State(state.clone()),
        auth_headers("tok_creq_av"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 11, 11], [12, 12, 12]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req3_resp.status(), StatusCode::OK);
    let req3_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req3_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    let acc_resp = respond_cession(
        ConnectInfo(addr3),
        State(state.clone()),
        auth_headers("tok_creq_bv"),
        Path(req3_id),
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
    assert_eq!(acc_json["accepted"], true);
    assert_eq!(acc_json["ceded_cells"], 2);
    assert_eq!(acc_json["ceded_cores"], 1);

    {
        let b = state.board.read();
        let c1 = b.cells[b.idx(11, 11)];
        assert_eq!(c1.faction_id, fid_a as u16);
        assert_eq!(c1.color_id, 1);
        assert_eq!(c1.layers, 2);
        assert!(!c1.is_core());
        let c2 = b.cells[b.idx(12, 12)];
        assert_eq!(c2.faction_id, fid_a as u16);
    }

    // 成立クールダウンにより B->A 方向への即時再要求は 429
    let accept_cd_resp = request_cession(
        ConnectInfo(addr3),
        State(state.clone()),
        auth_headers("tok_creq_al"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 13, 13]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(accept_cd_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let accept_cd_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(accept_cd_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        accept_cd_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("割譲が成立した直後"),
        "成立クールダウンエラーが返るべき: {:?}",
        accept_cd_json
    );
}

#[tokio::test]
async fn cession_combined_outgoing_limit_counts_offers_and_requests() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_leader = insert_test_user(&state.pool, "clim_al", "tok_clim_al").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_clim_al"),
            Json(CreateFactionPayload {
                name: "ClimA".into(),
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
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(a_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let mut target_fids = Vec::new();
    for i in 0..6usize {
        let u_tok = format!("tok_clim_u_{}", i);
        let _uid = insert_test_user(&state.pool, &format!("clim_u_{}", i), &u_tok).await;
        let x = 20 + i * 4;
        let target_addr: SocketAddr = format!("127.0.1.{}:12345", i + 1).parse().unwrap();
        assert_eq!(
            create_faction(
                ConnectInfo(target_addr),
                State(state.clone()),
                auth_headers(&u_tok),
                Json(CreateFactionPayload {
                    name: format!("ClimF{}", i),
                    color_id: (10 + i) as i64,
                    x: Some(x as i64),
                    y: Some(20),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        let tfid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = ?")
            .bind(format!("ClimF{}", i))
            .fetch_one(&state.pool)
            .await
            .unwrap();
        {
            let mut b = state.board.write();
            let ia = b.idx(x + 1, 20);
            b.cells[ia].faction_id = fid_a as u16;
            b.cells[ia].color_id = 1;
            b.cells[ia].layers = 1;
            let it = b.idx(x + 2, 20);
            b.cells[it].faction_id = tfid as u16;
            b.cells[it].color_id = (10 + i) as u8;
            b.cells[it].layers = 1;
            let cids: Vec<usize> = (0..b.total_chunks).collect();
            b.mark_index_dirty_ids(&cids);
        }
        sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?")
            .bind(tfid)
            .execute(&state.pool)
            .await
            .unwrap();
        target_fids.push((tfid, x));
    }

    let addr_send: SocketAddr = "127.0.2.1:12345".parse().unwrap();
    for &(tfid, x) in &target_fids[..3] {
        assert_eq!(
            propose_cession(
                ConnectInfo(addr_send),
                State(state.clone()),
                auth_headers("tok_clim_al"),
                Json(CessionProposePayload {
                    target_faction_id: tfid,
                    mode: "partial".into(),
                    spans: vec![[20, (x + 1) as u16, (x + 1) as u16]],
                    expected_core_count: None,
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }
    for &(tfid, x) in &target_fids[3..5] {
        assert_eq!(
            request_cession(
                ConnectInfo(addr_send),
                State(state.clone()),
                auth_headers("tok_clim_al"),
                Json(CessionRequestPayload {
                    from_faction_id: tfid,
                    mode: "partial".into(),
                    spans: vec![[20, (x + 2) as u16, (x + 2) as u16]],
                    agreed_debt_floor: None,
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }
    // 6件目の要求は提案＋要求の合算上限 (5件) 超過で 429
    let (tfid6, x6) = target_fids[5];
    let limit_resp = request_cession(
        ConnectInfo(addr_send),
        State(state.clone()),
        auth_headers("tok_clim_al"),
        Json(CessionRequestPayload {
            from_faction_id: tfid6,
            mode: "partial".into(),
            spans: vec![[20, (x6 + 2) as u16, (x6 + 2) as u16]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(limit_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let limit_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(limit_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        limit_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("最大5件まで"),
        "合算上限エラーが返るべき: {:?}",
        limit_json
    );
}

#[tokio::test]
async fn cession_send_rate_limiter_blocks_burst_without_consuming_on_errors() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "srl_al", "tok_srl_al").await;
    let a_vice = insert_test_user(&state.pool, "srl_av", "tok_srl_av").await;
    let a_vice2 = insert_test_user(&state.pool, "srl_av2", "tok_srl_av2").await;
    let _b_lead = insert_test_user(&state.pool, "srl_bl", "tok_srl_bl").await;
    let _c_lead = insert_test_user(&state.pool, "srl_cl", "tok_srl_cl").await;
    let addr_al: SocketAddr = "127.0.0.230:12345".parse().unwrap();
    let addr_av: SocketAddr = "127.0.0.231:12345".parse().unwrap();
    let addr_av2: SocketAddr = "127.0.0.234:12345".parse().unwrap();
    let addr_bl: SocketAddr = "127.0.0.232:12345".parse().unwrap();
    let addr_cl: SocketAddr = "127.0.0.233:12345".parse().unwrap();

    for (addr, tok, name, cid, x) in [
        (addr_al, "tok_srl_al", "SRLA", 1, 10),
        (addr_bl, "tok_srl_bl", "SRLB", 2, 11),
        (addr_cl, "tok_srl_cl", "SRLC", 3, 70),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload { name: name.into(), color_id: cid, x: Some(x), y: Some(10), expected_ap_cost: None }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SRLA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SRLB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SRLC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(ConnectInfo(addr_av), State(state.clone()), auth_headers("tok_srl_av"), Path(fid_a))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(ConnectInfo(addr_av2), State(state.clone()), auth_headers("tok_srl_av2"), Path(fid_a))
            .await
            .status(),
        StatusCode::OK
    );
    for vice_uid in [a_vice, a_vice2] {
        assert_eq!(
            update_member_permissions(
                ConnectInfo(addr_al),
                State(state.clone()),
                auth_headers("tok_srl_al"),
                Path((fid_a, vice_uid)),
                Json(UpdatePermissionsPayload { is_vice_leader: true }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    // 非中核マスを1マス追加して副主でも部分割譲できるようにする
    {
        let mut b = state.board.write();
        let ia = b.idx(10, 11);
        b.cells[ia].faction_id = fid_a as u16;
        b.cells[ia].color_id = 1;
        b.cells[ia].layers = 1;
        let cid = b.chunk_id(10, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();

    let permits = state.encirclement_diag_sem.acquire_many(
        state.encirclement_diag_sem.available_permits() as u32,
    ).await.unwrap();
    let busy = propose_cession(
        ConnectInfo(addr_av), State(state.clone()), auth_headers("tok_srl_av"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    ).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(permits);

    // 1. 隣接なし(400)を複数回送ってもレート制限トークンを消費しないこと
    for _ in 0..3 {
        assert_eq!(
            propose_cession(
                ConnectInfo(addr_av),
                State(state.clone()),
                auth_headers("tok_srl_av"),
                Json(CessionProposePayload {
                    target_faction_id: fid_c,
                    mode: "partial".into(),
                    spans: vec![[11, 10, 10]],
                    expected_core_count: None,
                }),
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }

    // 2. 1回目の正常送信 (トークン消費 1/5) と重複(409) 3回（消費しないこと）
    let p1_resp = propose_cession(
        ConnectInfo(addr_av),
        State(state.clone()),
        auth_headers("tok_srl_av"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(p1_resp.status(), StatusCode::OK);
    let mut current_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(p1_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    for _ in 0..3 {
        assert_eq!(
            propose_cession(
                ConnectInfo(addr_av),
                State(state.clone()),
                auth_headers("tok_srl_av"),
                Json(CessionProposePayload {
                    target_faction_id: fid_b,
                    mode: "partial".into(),
                    spans: vec![[11, 10, 10]],
                    expected_core_count: None,
                }),
            )
            .await
            .status(),
            StatusCode::CONFLICT
        );
    }

    // 3. 取り下げて残りのバースト枠 4 回（計 5 回）は別メンバー（勢力主）からもすべて成功すること
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr_al),
            State(state.clone()),
            auth_headers("tok_srl_al"),
            Path(current_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.cession_cancel_cooldown.clear();

    for idx in 0..4 {
        let (use_addr, use_tok) = match idx {
            2 => (addr_al, "tok_srl_al"),
            _ => (addr_av2, "tok_srl_av2"),
        };
        let resp = propose_cession(
            ConnectInfo(use_addr),
            State(state.clone()),
            auth_headers(use_tok),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[11, 10, 10]],
                expected_core_count: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK, "バースト上限5回目までは成功するべき (idx={})", idx);
        current_id = serde_json::from_slice::<serde_json::Value>(
            &axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap()["id"]
            .as_i64()
            .unwrap();
        assert_eq!(
            cancel_cession(
                ConnectInfo(use_addr),
                State(state.clone()),
                auth_headers(use_tok),
                Path(current_id),
            )
            .await
            .status(),
            StatusCode::OK
        );
        state.cession_cancel_cooldown.clear();
    }

    // 4. 6回目の送信は勢力単位レート制限により 429 になること
    let blocked_resp = propose_cession(
        ConnectInfo(addr_al),
        State(state.clone()),
        auth_headers("tok_srl_al"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let blocked_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(blocked_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert!(
        blocked_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("短時間に割譲提案・要求を連続送信しすぎています"),
        "勢力単位レート制限エラーが返るべき: {:?}",
        blocked_json
    );

    // 5. 上限到達済みの状態では、非隣接(通常なら盤面走査後に400)でも事前チェックで即429が返ること
    let early_blocked_resp = propose_cession(
        ConnectInfo(addr_al),
        State(state.clone()),
        auth_headers("tok_srl_al"),
        Json(CessionProposePayload {
            target_faction_id: fid_c,
            mode: "partial".into(),
            spans: vec![[11, 10, 10]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(early_blocked_resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[test]
fn cession_owner_requires_both_original_session_and_faction() {
    let mut headers = logout_headers("original");
    headers.insert("x-expected-faction-id", HeaderValue::from_static("7"));
    assert!(super::super::cession::matches_cession_owner(&headers, 7));
    assert!(!super::super::cession::matches_cession_owner(&headers, 8));
    headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer other"));
    assert!(!super::super::cession::matches_cession_owner(&headers, 7));
}

#[tokio::test]
async fn cession_round_trip_clears_db_encirclement_without_revival_on_reload() {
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

    let _a = insert_test_user(&state.pool, "enc_a", "tok_enc_a").await;
    let _b = insert_test_user(&state.pool, "enc_b", "tok_enc_b").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_enc_a"),
            Json(CreateFactionPayload {
                name: "EncA".into(),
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
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_enc_b"),
            Json(CreateFactionPayload {
                name: "EncB".into(),
                color_id: 2,
                x: Some(12),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'EncA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'EncB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A の非中核領土 (11,10) に包囲カウントを設定し、無関係なセル (50,50) を保留解除キューに入れておく
    let (target_idx, unrelated_idx, chunk_payloads) = {
        let mut b = state.board.write();
        let idx = b.idx(11, 10);
        b.cells[idx].faction_id = fid_a as u16;
        b.cells[idx].color_id = 1;
        b.cells[idx].layers = 1;
        b.cell_encirclement.insert(
            idx,
            crate::board::CellEncirclement {
                owner_faction_id: fid_a as u16,
                ticks: 3,
            },
        );
        let unrelated = b.idx(50, 50);
        b.restore_encirclement_cleared_cells(&[unrelated]);
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
        let payloads = b.extract_chunks_bytes_with_diffs(&[(11, 10, b.cells[idx])]);
        (idx, unrelated, payloads)
    };
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::save_chunks_in_tx(&mut tx, 1, &chunk_payloads)
            .await
            .unwrap();
        let enc_map = state.board.read().cell_encirclement.clone();
        crate::db::replace_encirclement_in_tx(&mut tx, 1, &enc_map)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // 1回目: A -> B へ (11,10) を部分割譲し承認（定期保存は動かさない）
    let ab_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_enc_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(ab_resp.status(), StatusCode::OK);
    let ab_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ab_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_enc_b"),
            Path(ab_id),
            Json(CessionRespondPayload {
                accept: true,
                expire_if_empty: false,
                confirmation_token: None,
                accepted_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 割譲セルの包囲行と該当保留分だけが消え、無関係セルの保留分は残ること
    {
        let b = state.board.read();
        assert!(!b.cell_encirclement.contains_key(&target_idx));
        assert!(!b.is_encirclement_cleared_pending(target_idx));
        assert!(b.is_encirclement_cleared_pending(unrelated_idx));
    }
    let db_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_encirclement WHERE season_id = 1 AND cell_idx = ?",
    )
    .bind(target_idx as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_cnt, 0);

    // 2回目: クールダウンを外し、B -> A へ (11,10) を割譲し戻す（定期保存なし）
    state.cession_accept_cooldown.clear();
    let ba_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_enc_b"),
        Json(CessionProposePayload {
            target_faction_id: fid_a,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(ba_resp.status(), StatusCode::OK);
    let ba_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ba_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_enc_a"),
            Path(ba_id),
            Json(CessionRespondPayload {
                accept: true,
                expire_if_empty: false,
                confirmation_token: None,
                accepted_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 定期保存なしで DB から盤面を再読込しても、古い包囲カウントが復活しないこと
    let (reloaded, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.cells[target_idx].faction_id, fid_a as u16);
    assert!(
        !reloaded.cell_encirclement.contains_key(&target_idx),
        "割譲往復後の再読込で古い包囲カウントが復活してはいけない"
    );
}

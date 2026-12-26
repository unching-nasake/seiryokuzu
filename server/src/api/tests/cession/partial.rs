use super::*;

#[tokio::test]
async fn cession_partial_permissions_demotes_core_and_records_highlight_spans() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_leader = insert_test_user(&state.pool, "ces_a_lead", "tok_ces_al").await;
    let a_vice = insert_test_user(&state.pool, "ces_a_vice", "tok_ces_av").await;
    let _a_plain = insert_test_user(&state.pool, "ces_a_plain", "tok_ces_ap").await;
    let b_leader = insert_test_user(&state.pool, "ces_b_lead", "tok_ces_bl").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 勢力 A (色1) と勢力 B (色20) を設立
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ces_al"),
            Json(CreateFactionPayload { name: "CessA".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ces_bl"),
            Json(CreateFactionPayload { name: "CessB".into(), color_id: 20, x: Some(12), y: Some(11), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(a_leader).fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(b_leader).fetch_one(&state.pool).await.unwrap();

    // 勢力 A に副主・一般メンバーを追加
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ces_av"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ces_ap"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_a).bind(a_vice).execute(&state.pool).await.unwrap();

    // 勢力 A の領土を追加（(10,10)中核に加えて (11,10)中核3層, (12,10)通常2層, (13,10)中核1層）
    {
        let mut b = state.board.write();
        for (x, layers, core) in [(11, 3, true), (12, 2, false), (13, 1, true)] {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = layers;
            b.cells[idx].set_core(core);
            b.mark_chunk_dirty(x, 10);
        }
        let cid = b.chunk_id(10, 10);
        b.mark_index_dirty_ids(&[cid]);
    }
    sqlx::query("UPDATE factions SET territory_count = 4, core_count = 3 WHERE id = ?")
        .bind(fid_a).execute(&state.pool).await.unwrap();

    // 評価開始を待ち、読み取り完了から操作ロック獲得までに盤面を更新する。
    let guard = state.action_mutex.lock().await;
    let proposal = tokio::spawn(propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_ces_al"),
        Json(CessionProposePayload {
            target_faction_id: fid_b, mode: "partial".into(), spans: vec![[10, 11, 12]],
            expected_core_count: None,
        }),
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.cession_eval_limiter.entry_count_for_test() == 0 {
            tokio::task::yield_now().await;
        }
        let _finished = state.season_lifecycle_lock.write().await;
        state.bump_paint_version(1, fid_a as u16, fid_b as u16);
    }).await.unwrap();
    drop(guard);
    assert_eq!(proposal.await.unwrap().status(), StatusCode::CONFLICT);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(count, 0);

    // 一般メンバーの割譲提案は 403
    let plain_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_ap"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: None,
        }),
    ).await;
    assert_eq!(plain_resp.status(), StatusCode::FORBIDDEN);

    // 副主が全領土を選択（mode=partial で全4マス指定）しても全領土割譲扱いで 403
    let vice_all_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_av"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 10, 13]],
            expected_core_count: None,
        }),
    ).await;
    assert_eq!(vice_all_resp.status(), StatusCode::FORBIDDEN);

    // 副主が一部領土 (11,10)-(12,10)（中核1 + 通常1）を割譲提案 -> 200
    let guard = state.action_mutex.lock().await;
    let vice_proposal = tokio::spawn(propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_av"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: None,
        }),
    ));
    // 評価後に別勢力が塗っても提案できる。
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    state.bump_paint_version(1, 0, 999);
    drop(guard);
    let vice_prop_resp = vice_proposal.await.unwrap();
    assert_eq!(vice_prop_resp.status(), StatusCode::OK);
    let prop_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(vice_prop_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    let prop_id = prop_json["id"].as_i64().unwrap();
    assert_eq!(prop_json["mode"], "partial");
    assert_eq!(prop_json["cell_count"], 2);
    assert_eq!(prop_json["core_count"], 1);

    // 詳細取得 API で active_spans と active_core_count を確認
    let detail_resp = get_cession_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_bl"),
        Path(prop_id),
    ).await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(detail_json["active_spans"], serde_json::json!([[10, 11, 12]]));
    assert_eq!(detail_json["active_cell_count"], 2);
    assert_eq!(detail_json["active_core_count"], 1);
    assert_eq!(detail_json["would_lose_all_on_partial"], false);

    let token = detail_json["confirmation_token"].as_str().unwrap().to_owned();
    // 対象の中核数だけが変わっても、再確認までは提案を残して拒否する。
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 10);
        b.cells[idx].set_core(true);
        b.mark_chunk_dirty(12, 10);
    }
    assert_eq!(
        respond_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_ces_bl"), Path(prop_id),
            Json(CessionRespondPayload {
                accept: true, expire_if_empty: false, confirmation_token: Some(token.clone()), accepted_debt_floor: None,
            }),
        ).await.status(),
        StatusCode::CONFLICT
    );
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 10);
        b.cells[idx].set_core(false);
        b.mark_chunk_dirty(12, 10);
    }

    // B の勢力主が承認
    let acc_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_bl"),
        Path(prop_id),
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: Some(token), accepted_debt_floor: None }),
    ).await;
    assert_eq!(acc_resp.status(), StatusCode::OK);
    let acc_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(acc_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(acc_json["accepted"], true);
    assert_eq!(acc_json["is_annexation"], false);
    assert_eq!(acc_json["ceded_cells"], 2);
    assert_eq!(acc_json["ceded_cores"], 1);

    // 中核・通常マスともに層数を維持して勢力 B の非中核になる
    {
        let b = state.board.read();
        for (x, layers) in [(11, 3), (12, 2)] {
            let c = b.cells[b.idx(x, 10)];
            assert_eq!(c.faction_id, fid_b as u16);
            assert_eq!(c.color_id, 20);
            assert_eq!(c.layers, layers);
            assert!(!c.is_core(), "割譲された中核マスも非中核になるべき");
            assert_eq!(c.old_core_faction, 0);
            assert_eq!(c.old_core_ttl(), 0);
        }
        // (10,10), (13,10) は A のまま
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, fid_a as u16);
        assert_eq!(b.cells[b.idx(13, 10)].faction_id, fid_a as u16);
    }

    // DB 統計の検証: A は 2マス/2中核、B は 3マス/1中核
    let (a_terr, a_core): (i64, i64) = sqlx::query_as("SELECT territory_count, core_count FROM factions WHERE id = ?")
        .bind(fid_a).fetch_one(&state.pool).await.unwrap();
    let (b_terr, b_core): (i64, i64) = sqlx::query_as("SELECT territory_count, core_count FROM factions WHERE id = ?")
        .bind(fid_b).fetch_one(&state.pool).await.unwrap();
    assert_eq!((a_terr, a_core), (2, 2));
    assert_eq!((b_terr, b_core), (3, 1));

    // 行動ログ API で highlight_spans が返ること
    let logs_resp = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ces_bl"),
        axum::extract::Query(LogsQuery {
            category: Some("diplomacy".into()),
            limit: Some(10),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        }),
    ).await;
    assert_eq!(logs_resp.status(), StatusCode::OK);
    let logs_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(logs_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    let logs = logs_json["logs"].as_array().unwrap();
    assert_eq!(logs[0]["faction_id"], fid_b);
    assert_eq!(logs[0]["target_faction_id"], fid_a);
    assert_eq!(logs[0]["highlight_spans"], serde_json::json!([[10, 11, 12]]));
    assert!(logs[0].get("highlight_cells").is_none());
    let acc_log_summary = logs[0]["summary"].as_str().unwrap();
    let prop_log_summary = logs[1]["summary"].as_str().unwrap();
    assert_eq!(acc_log_summary, "「CessA」からの割譲承認（2 マス）");
    assert_eq!(prop_log_summary, "「CessB」へ割譲提案（2 マス）");
    assert!(!acc_log_summary.contains("うち中核") && !acc_log_summary.contains("非中核化"));
    assert!(!prop_log_summary.contains("うち中核") && !prop_log_summary.contains("非中核化"));
}

#[tokio::test]
async fn cession_partial_guards_against_unexpected_total_loss() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "grd_a", "tok_grd_a").await;
    let _b_lead = insert_test_user(&state.pool, "grd_b", "tok_grd_b").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_grd_a"),
            Json(CreateFactionPayload { name: "GrdA".into(), color_id: 3, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_grd_b"),
            Json(CreateFactionPayload { name: "GrdB".into(), color_id: 4, x: Some(12), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'GrdA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'GrdB'").fetch_one(&state.pool).await.unwrap();

    {
        let mut b = state.board.write();
        let idx = b.idx(11, 10);
        b.cells[idx].faction_id = fid_a as u16;
        b.cells[idx].color_id = 3;
        b.cells[idx].layers = 1;
        let cid = b.chunk_id(11, 10);
        b.mark_index_dirty_ids(&[cid]);
    }
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?").bind(fid_a).execute(&state.pool).await.unwrap();

    // 部分割譲 (11,10) を提案
    sqlx::query("CREATE TRIGGER fail_notice BEFORE INSERT ON user_notifications BEGIN SELECT RAISE(ABORT, 'test'); END")
        .execute(&state.pool).await.unwrap();
    let failed = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_grd_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "partial".into(), spans: vec![[10, 11, 11]], expected_core_count: None }),
    ).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(count, 0);
    sqlx::query("DROP TRIGGER fail_notice").execute(&state.pool).await.unwrap();

    let prop_resp = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_grd_a"),
        Json(CessionProposePayload { target_faction_id: fid_b, mode: "partial".into(), spans: vec![[10, 11, 11]], expected_core_count: None }),
    ).await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX).await.unwrap()
    ).unwrap()["id"].as_i64().unwrap();

    // 承認前に残っていた (10,10) が失われる
    {
        let mut b = state.board.write();
        let idx = b.idx(10, 10);
        b.cells[idx].faction_id = 0;
        b.cells[idx].set_core(false);
        let cid = b.chunk_id(10, 10);
        b.mark_index_dirty_ids(&[cid]);
    }

    // partial なのに全領土を失う状態になったため 409 Conflict で拒否されること
    let acc_resp = respond_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_grd_b"),
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    ).await;
    assert_eq!(acc_resp.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn cession_partial_rejects_total_coverage_auto_promotion_and_all_core_loss() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a = insert_test_user(&state.pool, "cg_a", "tok_cg_a").await;
    let _b = insert_test_user(&state.pool, "cg_b", "tok_cg_b").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_a"),
            Json(CreateFactionPayload { name: "CGA".into(), color_id: 1, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_b"),
            Json(CreateFactionPayload { name: "CGB".into(), color_id: 2, x: Some(11), y: Some(11), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CGA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CGB'").fetch_one(&state.pool).await.unwrap();

    // A に (11,10) 中核 と (12,10) 非中核 を追加（合計: 3マス・2中核）
    {
        let mut b = state.board.write();
        for (x, core) in [(11usize, true), (12usize, false)] {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(core);
        }
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 3, core_count = 2 WHERE id = ?")
        .bind(fid_a).execute(&state.pool).await.unwrap();

    // 1. 勢力主でも mode="partial" で全領土指定は自動昇格せず 409 Conflict
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[10, 10, 12]],
                expected_core_count: None,
            }),
        ).await.status(),
        StatusCode::CONFLICT
    );

    // 2. 非中核 (12,10) を残しても中核2マス (10,10)-(11,10) を全て選択する部分割譲は 400 Bad Request
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[10, 10, 11]],
                expected_core_count: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );

    // 中核が元からない場合も部分割譲にはできない。
    let set_cores = |core| {
        let mut b = state.board.write();
        for x in [10, 11] {
            let idx = b.idx(x, 10);
            b.cells[idx].set_core(core);
        }
        let cid = b.chunk_id(10, 10);
        b.mark_index_dirty_ids(&[cid]);
    };
    set_cores(false);
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b, mode: "partial".into(), spans: vec![[10, 11, 11]],
                expected_core_count: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    set_cores(true);

    // 3. 中核1マス (11,10) のみの部分割譲は成功 -> その後別の中核 (10,10) が失われると承認が 409 で拒否される
    let ok_prop = propose_cession(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
            expected_core_count: None,
        }),
    ).await;
    assert_eq!(ok_prop.status(), StatusCode::OK);
    let prop_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(ok_prop.into_body(), usize::MAX).await.unwrap(),
    ).unwrap()["id"].as_i64().unwrap();

    {
        let mut b = state.board.write();
        let idx = b.idx(10, 10);
        b.cells[idx].faction_id = 0;
        b.cells[idx].set_core(false);
        let cid = b.chunk_id(10, 10);
        b.mark_index_dirty_ids(&[cid]);
    }

    let detail_resp = get_cession_proposal(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_b"), Path(prop_id),
    ).await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(detail_json["would_lose_all_cores_on_partial"], true);
    assert_eq!(detail_json["would_lose_all_on_partial"], false);

    assert_eq!(
        respond_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_cg_b"),
            Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        ).await.status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn cession_partial_rejects_filtered_spans_exceeding_limit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a = insert_test_user(&state.pool, "sp_a", "tok_sp_a").await;
    let _b = insert_test_user(&state.pool, "sp_b", "tok_sp_b").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_sp_a"),
            Json(CreateFactionPayload { name: "SpA".into(), color_id: 1, x: Some(0), y: Some(0), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_sp_b"),
            Json(CreateFactionPayload { name: "SpB".into(), color_id: 2, x: Some(99), y: Some(99), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SpA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SpB'").fetch_one(&state.pool).await.unwrap();

    // 市松模様で A の領土を 5,000 マス作成し、フィルタ後スパンが 5,000 (> MAX_CESSION_SPANS=4000) になるようにする
    // 最後の1行 (y=99) の一部は残すため y=0..98 を市松にする（各行50スパン × 99行 = 4,950スパン）
    {
        let mut b = state.board.write();
        for y in 0..99usize {
            for x in (0..100usize).step_by(2) {
                let cx = x + (y % 2);
                if cx < 100 {
                    let idx = b.idx(cx, y);
                    b.cells[idx].faction_id = fid_a as u16;
                    b.cells[idx].color_id = 1;
                    b.cells[idx].layers = 1;
                }
            }
        }
        // (0,99) を残存領土として保持
        let rem_idx = b.idx(0, 99);
        b.cells[rem_idx].faction_id = fid_a as u16;
        b.cells[rem_idx].color_id = 1;
        b.cells[rem_idx].layers = 1;
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    // 入力は 99 スパンのみだが、フィルタ後の active_spans は 4,950 件になり上限超過で 400 になること
    let input_spans: Vec<[u16; 3]> = (0..99u16).map(|y| [y, 0, 99]).collect();
    assert_eq!(
        propose_cession(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_sp_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: input_spans,
                expected_core_count: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn cession_requires_adjacency_on_propose_and_accept() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "adj_a", "tok_adj_a").await;
    let _b_lead = insert_test_user(&state.pool, "adj_b", "tok_adj_b").await;
    let _c_lead = insert_test_user(&state.pool, "adj_c", "tok_adj_c").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // A: (10,10), B: (12,11)（Aに後述の(11,10)で斜め隣接）, C: (50,50)（非隣接）
    for (tok, name, cid, x, y) in [
        ("tok_adj_a", "AdjA", 1, 10, 10),
        ("tok_adj_b", "AdjB", 2, 12, 11),
        ("tok_adj_c", "AdjC", 3, 50, 50),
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
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AdjB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AdjC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AdjA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A に非中核マス (9,10)（Bと非隣接）と (11,10)（B(12,11)と斜め8近傍隣接）を追加
    {
        let mut b = state.board.write();
        for x in [9usize, 11usize] {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
        }
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 3 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 離れた勢力 C への部分割譲・全領土割譲（併合）はいずれも 400 Bad Request
    assert_eq!(
        propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_c,
                mode: "partial".into(),
                spans: vec![[10, 11, 11]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_c,
                mode: "all".into(),
                spans: vec![],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 2. B(12,11) に接していない (9,10) のみを指定した部分割譲は 400 Bad Request
    assert_eq!(
        propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[10, 9, 9]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 3. B(12,11) と斜め8近傍隣接する (11,10) の部分割譲は 200 OK
    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_adj_a"),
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
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 詳細取得時は隣接しているため not_adjacent_to_target = false
    let detail_ok: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_cession_proposal(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_adj_b"),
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
    assert_eq!(detail_ok["not_adjacent_to_target"], false);

    // 4. 承認前に戦況変化で B が (12,11) を失い (30,30) に移動して非隣接になった場合
    {
        let mut b = state.board.write();
        let old_b = b.idx(12, 11);
        b.cells[old_b].faction_id = 0;
        b.cells[old_b].set_core(false);
        let new_b = b.idx(30, 30);
        b.cells[new_b].faction_id = fid_b as u16;
        b.cells[new_b].color_id = 2;
        b.cells[new_b].layers = 1;
        b.cells[new_b].set_core(true);
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    let detail_lost: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_cession_proposal(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_adj_b"),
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
    assert_eq!(detail_lost["not_adjacent_to_target"], true);

    // 承認は 409 Conflict で拒否されること
    assert_eq!(
        respond_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_b"),
            Path(prop_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 5. 斜め8近傍隣接時の全領土割譲（併合）も成功すること（(12,11) に B を復帰させて再検証）
    assert_eq!(
        cancel_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_a"),
            Path(prop_id),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.cession_cancel_cooldown.clear();
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 11);
        b.cells[idx].faction_id = fid_b as u16;
        b.cells[idx].color_id = 2;
        b.cells[idx].layers = 1;
        let cid = b.chunk_id(12, 11);
        b.mark_index_dirty_ids(&[cid]);
    }
    assert_eq!(
        propose_cession(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_adj_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "all".into(),
                spans: vec![],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn cession_preserves_third_party_old_core_and_clears_recipient_old_core() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_lead = insert_test_user(&state.pool, "cp_a", "tok_cp_a").await;
    let b_lead = insert_test_user(&state.pool, "cp_b", "tok_cp_b").await;
    let _c_lead = insert_test_user(&state.pool, "cp_c", "tok_cp_c").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for (tok, name, cid, x, y) in [
        ("tok_cp_a", "CessOldA", 1, 10, 10),
        ("tok_cp_b", "CessOldB", 20, 12, 11),
        ("tok_cp_c", "CessOldC", 35, 70, 70),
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
        .bind(a_lead)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(b_lead)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CessOldC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 勢力Aに (11,10): 非中核・第三国Cの有効旧中核(ttl=7)、(12,10): 非中核・割譲先B自身の有効旧中核(ttl=5) を配置
    {
        let mut b = state.board.write();
        let idx_third = b.idx(11, 10);
        b.cells[idx_third].faction_id = fid_a as u16;
        b.cells[idx_third].color_id = 1;
        b.cells[idx_third].layers = 1;
        b.cells[idx_third].set_core(false);
        b.cells[idx_third].old_core_faction = fid_c as u16;
        b.cells[idx_third].set_old_core_ttl(7);

        let idx_rec = b.idx(12, 10);
        b.cells[idx_rec].faction_id = fid_a as u16;
        b.cells[idx_rec].color_id = 1;
        b.cells[idx_rec].layers = 1;
        b.cells[idx_rec].set_core(false);
        b.cells[idx_rec].old_core_faction = fid_b as u16;
        b.cells[idx_rec].set_old_core_ttl(5);

        let cid = b.chunk_id(10, 10);
        b.mark_index_dirty_ids(&[cid]);
        b.mark_chunk_dirty_ids(&[cid]);
    }
    sqlx::query("UPDATE factions SET territory_count = 3, core_count = 1 WHERE id = ?")
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();

    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cp_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prop_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let prop_id = prop_json["id"].as_i64().unwrap();

    let acc_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cp_b"),
        Path(prop_id),
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    )
    .await;
    assert_eq!(acc_resp.status(), StatusCode::OK);

    // インメモリ盤面: (11,10) は第三国Cの旧中核履歴保持、(12,10) は割譲先B旧中核が消去され非中核維持
    {
        let b = state.board.read();
        let c_third = b.cells[b.idx(11, 10)];
        assert_eq!(c_third.faction_id, fid_b as u16);
        assert!(!c_third.is_core());
        assert_eq!(c_third.old_core_faction, fid_c as u16);
        assert_eq!(c_third.old_core_ttl(), 7);

        let c_rec = b.cells[b.idx(12, 10)];
        assert_eq!(c_rec.faction_id, fid_b as u16);
        assert!(!c_rec.is_core());
        assert_eq!(c_rec.old_core_faction, 0);
        assert_eq!(c_rec.old_core_ttl(), 0);
    }

    // DB 永続化チャンクおよび統計も一致すること
    let (b_terr, b_core): (i64, i64) =
        sqlx::query_as("SELECT territory_count, core_count FROM factions WHERE id = ?")
            .bind(fid_b)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((b_terr, b_core), (3, 1));

    let mut reloaded = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let chunk_rows = sqlx::query("SELECT chunk_id, data FROM chunks WHERE season_id = ?")
        .bind(1i64)
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(!chunk_rows.is_empty());
    for row in chunk_rows {
        let cid: i64 = row.get("chunk_id");
        let blob: Vec<u8> = row.get("data");
        reloaded.load_chunk_bytes(cid as usize, &blob).unwrap();
    }
    let r_third = reloaded.cells[reloaded.idx(11, 10)];
    assert_eq!(r_third.faction_id, fid_b as u16);
    assert!(!r_third.is_core());
    assert_eq!(r_third.old_core_faction, fid_c as u16);
    assert_eq!(r_third.old_core_ttl(), 7);
    let r_rec = reloaded.cells[reloaded.idx(12, 10)];
    assert_eq!(r_rec.faction_id, fid_b as u16);
    assert!(!r_rec.is_core());
    assert_eq!(r_rec.old_core_faction, 0);
    assert_eq!(r_rec.old_core_ttl(), 0);
}

#[tokio::test]
async fn propose_cession_rejects_full_1000x1000_spans_quickly_without_dos() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(1000, 1000, &vec![1u8; 1000 * 1000]);
    let idx_core = board.idx(10, 10);
    board.cells[idx_core].faction_id = 1;
    board.cells[idx_core].color_id = 1;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);
    let idx_sub = board.idx(11, 10);
    board.cells[idx_sub].faction_id = 1;
    board.cells[idx_sub].color_id = 1;
    board.cells[idx_sub].layers = 1;
    board.mark_index_dirty_ids(&[board.chunk_id(10, 10), board.chunk_id(11, 10)]);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'ces_dos_1', 'h', 50, 1, ?), (2, 'ces_dos_2', 'h', 50, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'C1', 1, 1, 100, 2, 1, 1, ?), (2, 1, 'C2', 2, 2, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?))",
    )
    .bind(hash_session_token("tok_ces_dos"))
    .bind(&now)
    .bind(&exp)
    .execute(&state.pool)
    .await
    .unwrap();

    let spans: Vec<[u16; 3]> = (0..1000u16).map(|y| [y, 0, 999]).collect();
    let started = std::time::Instant::now();
    let resp = propose_cession(
        ConnectInfo("127.0.0.10:12345".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_ces_dos"),
        Json(CessionProposePayload {
            target_faction_id: 2,
            mode: "partial".into(),
            spans,
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "1000x1000 全盤面スパンの評価が遅延しました: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cession_offer_and_request_support_overseas_coastal_and_validate_on_accept() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let size = 100usize;
    let mut terrain = vec![0u8; size * size];
    // 島A (外海西): x=4..=12, y=4..=12
    for y in 4..=12 {
        for x in 4..=12 {
            terrain[y * size + x] = 1;
        }
    }
    // 島B (外海東): x=20..=28, y=4..=12
    for y in 4..=12 {
        for x in 20..=28 {
            terrain[y * size + x] = 1;
        }
    }
    // 島C (内陸湖を含む独立島): x=50..=62, y=50..=62（内陸湖 x=54..=58, y=54..=58）
    for y in 50..=62 {
        for x in 50..=62 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 54..=58 {
        for x in 54..=58 {
            terrain[y * size + x] = 0;
        }
    }

    let board = Board::from_terrain(size, size, &terrain);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _a_lead = insert_test_user(&state.pool, "sea_a", "tok_sea_a").await;
    let _b_lead = insert_test_user(&state.pool, "sea_b", "tok_sea_b").await;
    let _c_lead = insert_test_user(&state.pool, "sea_c", "tok_sea_c").await;
    let mut ip_seq = 1u16;
    let mut next_addr = || -> SocketAddr {
        ip_seq += 1;
        SocketAddr::from(([127, 0, 2, (ip_seq & 0xff) as u8], 12000))
    };

    // A: 本拠(6,6)[内陸], B: 本拠(24,6)[内陸], C: 本拠(53,56)[内陸湖沿岸]
    for (tok, name, cid, x, y) in [
        ("tok_sea_a", "SeaA", 1, 6, 6),
        ("tok_sea_b", "SeaB", 2, 24, 6),
        ("tok_sea_c", "SeaC", 3, 53, 56),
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
                    y: Some(y),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SeaA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SeaB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'SeaC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A に内陸(7,6) と 外海沿岸(12,6),(12,7) を付与
    // B に内陸(23,6) と 外海沿岸(20,6),(20,7) を付与
    {
        let mut b = state.board.write();
        for (x, y) in [(7, 6), (12, 6), (12, 7)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
        }
        for (x, y) in [(23, 6), (20, 6), (20, 7)] {
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = fid_b as u16;
            b.cells[idx].color_id = 2;
            b.cells[idx].layers = 1;
        }
        let cids: Vec<usize> = (0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&cids);
    }
    sqlx::query("UPDATE factions SET territory_count = 4, core_count = 1 WHERE id IN (?, ?)")
        .bind(fid_a)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 割譲提案: 内陸のみ (7,6)->B は 400、別海域沿岸 (12,6)->C は 400
    assert_eq!(
        propose_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[6, 7, 7]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        propose_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_c,
                mode: "partial".into(),
                spans: vec![[6, 12, 12]],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 2. 割譲提案: 同一外海沿岸 (12,6)->B は 200 OK → B承認 200 OK
    let offer_resp = propose_cession(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_sea_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[6, 12, 12]],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(offer_resp.status(), StatusCode::OK);
    let offer_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(offer_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();
    let offer_detail: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_cession_proposal(
                ConnectInfo(next_addr()),
                State(state.clone()),
                auth_headers("tok_sea_b"),
                Path(offer_id),
            )
            .await
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(offer_detail["not_adjacent_to_target"], false);
    assert_eq!(
        respond_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_b"),
            Path(offer_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let b = state.board.read();
        let idx = b.idx(12, 6);
        assert_eq!(b.cells[idx].faction_id, fid_b as u16);
    }

    // 3. 割譲要求: A が B の内陸 (23,6) を要求は 400、C(別海域) の沿岸 (53,56) を要求も 400
    assert_eq!(
        request_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_a"),
            Json(CessionRequestPayload {
                from_faction_id: fid_b,
                mode: "partial".into(),
                spans: vec![[6, 23, 23]],
                agreed_debt_floor: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_a"),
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

    // 4. 割譲要求: A が B の外海沿岸 (20,6) を要求 -> 200 OK
    let req_resp = request_cession(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_sea_a"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[6, 20, 20]],
            agreed_debt_floor: None,
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);
    let req_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(req_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 5. 承認前に A が残りの外海沿岸 (12,7) を失うと not_adjacent_to_target=true かつ承認 409 Conflict
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 7);
        b.cells[idx].faction_id = 0;
        b.cells[idx].color_id = 0;
        b.cells[idx].layers = 0;
        let cid = b.chunk_id(12, 7);
        b.mark_index_dirty_ids(&[cid]);
    }
    let lost_detail: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(
            get_cession_proposal(
                ConnectInfo(next_addr()),
                State(state.clone()),
                auth_headers("tok_sea_b"),
                Path(req_id),
            )
            .await
            .into_body(),
            usize::MAX,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(lost_detail["not_adjacent_to_target"], true);
    assert_eq!(
        respond_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_b"),
            Path(req_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 6. A に外海沿岸 (12,7) を復帰させると承認 200 OK で (20,6) が A へ移転する
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 7);
        b.cells[idx].faction_id = fid_a as u16;
        b.cells[idx].color_id = 1;
        b.cells[idx].layers = 1;
        let cid = b.chunk_id(12, 7);
        b.mark_index_dirty_ids(&[cid]);
    }
    assert_eq!(
        respond_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_b"),
            Path(req_id),
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let b = state.board.read();
        let idx = b.idx(20, 6);
        assert_eq!(b.cells[idx].faction_id, fid_a as u16);
    }

    // 7. 海越えでの全領土割譲（併合）要求・提案も同一海域沿岸があれば 200 OK（別海域 C とは 400）
    state.cession_accept_cooldown.clear();
    assert_eq!(
        propose_cession(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_sea_a"),
            Json(CessionProposePayload {
                target_faction_id: fid_c,
                mode: "all".into(),
                spans: vec![],
                expected_core_count: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let annex_req = request_cession(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_sea_a"),
        Json(CessionRequestPayload {
            from_faction_id: fid_b,
            mode: "all".into(),
            spans: vec![],
            agreed_debt_floor: Some(0),
        }),
    )
    .await;
    assert_eq!(annex_req.status(), StatusCode::OK);
    let annex_off = propose_cession(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_sea_b"),
        Json(CessionProposePayload {
            target_faction_id: fid_a,
            mode: "all".into(),
            spans: vec![],
            expected_core_count: None,
        }),
    )
    .await;
    assert_eq!(annex_off.status(), StatusCode::OK);
}

#[tokio::test]
async fn cession_bbox_prefilter_skips_outside_and_falls_back_on_null_bbox() {
    let pool = init_memory_db().await.unwrap();
    let now_str = crate::db::now_rfc3339();
    for (id, name) in [(1i64, "A"), (2i64, "B"), (3i64, "C")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (?, 1, ?, ?, 0, 5, 1, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    }
    // 提案1: bbox=[10,20,12,20]、提案2: bbox_json='null'（フォールバック経路）
    let id1 = sqlx::query(
        "INSERT INTO cession_proposals (season_id, from_faction_id, to_faction_id, proposed_by, direction, mode, target_spans, cell_count, core_count, bbox_json, created_at) VALUES (1, 1, 2, 1, 'offer', 'partial', '[[20,10,12]]', 3, 0, '[10,20,12,20]', ?)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let id2 = sqlx::query(
        "INSERT INTO cession_proposals (season_id, from_faction_id, to_faction_id, proposed_by, direction, mode, target_spans, cell_count, core_count, bbox_json, created_at) VALUES (1, 1, 3, 1, 'offer', 'partial', '[[30,5,5]]', 1, 0, 'null', ?)",
    )
    .bind(&now_str)
    .execute(&pool)
    .await
    .unwrap()
    .last_insert_rowid();

    let eval_calls = std::sync::atomic::AtomicUsize::new(0);
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    // (9, 20) は提案1の bbox 外、かつ提案2の spans 外
    let cancelled1 = invalidate_empty_cessions_in_tx(
        &mut tx,
        1,
        &[(9, 20, 1, 2)],
        |_, _, _| {
            eval_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        },
    )
    .await
    .unwrap();
    assert!(cancelled1.is_empty());
    assert_eq!(eval_calls.load(std::sync::atomic::Ordering::Relaxed), 0);

    // (5, 30) は提案1の bbox 外だが、bbox='null' の提案2の spans には含まれる -> 提案2のみ自動解消
    let cancelled2 = invalidate_empty_cessions_in_tx(
        &mut tx,
        1,
        &[(5, 30, 1, 3)],
        |_, _, _| {
            eval_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(cancelled2.len(), 1);
    assert_eq!(cancelled2[0].proposal_id, id2);
    assert_eq!(eval_calls.load(std::sync::atomic::Ordering::Relaxed), 1);

    let rem: Option<i64> = sqlx::query_scalar("SELECT id FROM cession_proposals WHERE id = ?")
        .bind(id1)
        .fetch_optional(&pool)
        .await
        .unwrap();
    assert_eq!(rem, Some(id1));
}

#[tokio::test]
async fn propose_cession_rejects_stale_confirmation_for_core_or_ownership_change_and_allows_layer_change()
{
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

    let addr: SocketAddr = "127.0.0.1:41051".parse().unwrap();
    let _uid_a = insert_test_user(&state.pool, "c1_u_a", "tok_c1_a").await;
    let _uid_b = insert_test_user(&state.pool, "c1_u_b", "tok_c1_b").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_c1_a"),
            Json(CreateFactionPayload {
                name: "A1".into(),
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
            auth_headers("tok_c1_b"),
            Json(CreateFactionPayload {
                name: "B1".into(),
                color_id: 2,
                x: Some(13),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'A1'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'B1'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // A: (10,10)=中核, (11,10)=通常, (12,10)=通常 / B: (13,10)=中核
    {
        let mut board = state.board.write();
        for x in [11, 12] {
            let idx = board.idx(x, 10);
            board.cells[idx].faction_id = fid_a as u16;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(false);
        }
        let cids: Vec<usize> = (0..board.total_chunks).collect();
        board.mark_index_dirty_ids(&cids);
    }

    // 1. 確認後に1マスが中核化: 旧確認(expected_core_count=0)は409で未登録、再確認(1)は登録可能
    {
        let mut board = state.board.write();
        let idx = board.idx(12, 10);
        board.cells[idx].set_core(true);
    }
    let stale_core_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c1_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: Some(0),
        }),
    )
    .await;
    assert_eq!(stale_core_resp.status(), StatusCode::CONFLICT);
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cnt, 0);

    // 2. 重ね塗り数だけの変化: 確認時と同じ範囲・中核数なら従来どおり登録可能
    {
        let mut board = state.board.write();
        let idx = board.idx(11, 10);
        board.cells[idx].layers = 3;
    }
    let reconfirm_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c1_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: Some(1),
        }),
    )
    .await;
    assert_eq!(reconfirm_resp.status(), StatusCode::OK);
    sqlx::query("DELETE FROM cession_proposals WHERE season_id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    state.cession_send_limiter.clear();
    state.cession_eval_limiter.clear();

    // 3. 複数のうち1マスの領有だけ変化: 旧確認([10,11,12], core=1)は409で未登録、再確認([10,12,12], core=1)は登録可能
    {
        let mut board = state.board.write();
        let idx = board.idx(11, 10);
        board.cells[idx].faction_id = fid_b as u16;
        board.cells[idx].color_id = 2;
        let cids: Vec<usize> = (0..board.total_chunks).collect();
        board.mark_index_dirty_ids(&cids);
    }
    let stale_owner_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c1_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 11, 12]],
            expected_core_count: Some(1),
        }),
    )
    .await;
    assert_eq!(stale_owner_resp.status(), StatusCode::CONFLICT);
    let cnt_after_owner: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cession_proposals WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cnt_after_owner, 0);

    let reconfirm_owner_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c1_a"),
        Json(CessionProposePayload {
            target_faction_id: fid_b,
            mode: "partial".into(),
            spans: vec![[10, 12, 12]],
            expected_core_count: Some(1),
        }),
    )
    .await;
    assert_eq!(reconfirm_owner_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn cession_loss_hints_publish_only_after_commit_and_preserve_recapture() {
    let pool = init_memory_db().await.unwrap();
    let uid = insert_test_user(&pool, "hint_leader", "tok_hint_leader").await;
    for id in [1i64, 2] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at)
             VALUES (?, 1, ?, ?, ?, 5, 1, '2026')",
        ).bind(id).bind(format!("F{id}")).bind(id).bind(if id == 1 { uid } else { 0 })
            .execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, '2026')")
        .bind(uid)
        .execute(&pool)
        .await
        .unwrap();
    let id = sqlx::query(
        "INSERT INTO cession_proposals (season_id, from_faction_id, to_faction_id, proposed_by, direction, mode, target_spans, cell_count, core_count, bbox_json, created_at)
         VALUES (1, 1, 2, ?, 'offer', 'partial', '[[0,0,1]]', 2, 0, '[0,0,1,0]', '2026')",
    ).bind(uid).execute(&pool).await.unwrap().last_insert_rowid();
    sqlx::query(
        "INSERT INTO user_notifications (season_id,user_id,kind,title,message,action_kind,action_target_id,created_at)
         VALUES (1,?,'cession','','','cession_offer',?,'2026')",
    ).bind(uid).bind(id).execute(&pool).await.unwrap();
    let mut board = Board::from_terrain(100, 100, &vec![1; 10_000]);
    board.cells[0].faction_id = 1;
    board.cells[1].faction_id = 1;
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);

    for commit in [false, true] {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let (cancelled, pending) =
            invalidate_cessions_after_loss(&mut tx, &state, 1, 0, 1, (0, 0)).await.unwrap();
        assert!(cancelled.is_empty());
        assert!(state.cession_hints.lock().is_empty());
        if commit {
            tx.commit().await.unwrap();
            state.board.write().cells[0].faction_id = 2;
            pending.publish(&state);
        } else {
            tx.rollback().await.unwrap();
        }
    }
    assert!(state.cession_hints.lock().contains_key(&id));
    // 前方奪還後にヒント座標を失っても提案は残る。
    state.board.write().cells[0].faction_id = 1;
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let (cancelled, pending) =
        invalidate_cessions_after_loss(&mut tx, &state, 1, 0, 1, (1, 0)).await.unwrap();
    assert!(cancelled.is_empty());
    tx.commit().await.unwrap();
    state.board.write().cells[1].faction_id = 2;
    pending.publish(&state);

    let counts = "SELECT (SELECT count(*) FROM cession_proposals),
        (SELECT count(*) FROM user_notifications WHERE is_read = 1),
        (SELECT count(*) FROM user_notifications WHERE action_kind IS NULL)";
    for commit in [false, true] {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        assert_eq!(
            sqlx::query_as::<_, (i64, i64, i64)>(counts).fetch_one(&mut *tx).await.unwrap(),
            (1, 0, 0)
        );
        let (cancelled, pending) =
            invalidate_cessions_after_loss(&mut tx, &state, 1, 0, 1, (0, 0)).await.unwrap();
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].proposal_id, id);
        let mut notifications = Vec::new();
        cancelled[0].append_notifications(&mut notifications);
        crate::db::insert_user_notifications_in_tx(&mut tx, 1, &notifications).await.unwrap();
        assert_eq!(
            sqlx::query_as::<_, (i64, i64, i64)>(counts).fetch_one(&mut *tx).await.unwrap(),
            (0, 1, 1)
        );
        assert!(state.cession_hints.lock().contains_key(&id));
        if commit {
            tx.commit().await.unwrap();
            state.board.write().cells[0].faction_id = 2;
            pending.publish(&state);
        } else {
            tx.rollback().await.unwrap();
        }
    }
    assert!(state.cession_hints.lock().is_empty());
    assert_eq!(sqlx::query_as::<_, (i64, i64, i64)>(counts).fetch_one(&state.pool).await.unwrap(), (0, 1, 1));

    // 提案ゼロの検索結果も失敗したトランザクションから公開しない。
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let (_, _pending) = invalidate_cessions_after_loss(&mut tx, &state, 1, 0, 1, (2, 0)).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(!state.empty_cession_seasons.contains_key(&1));
}

use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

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
                accept: true, expire_if_empty: false, confirmation_token: Some(token.clone()),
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: Some(token) }),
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
    assert_eq!(acc_log_summary, "勢力「CessA」から領土 2 マスの割譲を承認した");
    assert_eq!(prop_log_summary, "勢力「CessB」へ領土 2 マスの割譲を提案した");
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
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
    ).await;
    assert_eq!(acc_resp.status(), StatusCode::CONFLICT);
}

async fn setup_annexation() -> (Arc<AppState>, SocketAddr, i64, i64, i64, i64) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_lead = insert_test_user(&state.pool, "anx_a_lead", "tok_anx_al").await;
    let a_vice = insert_test_user(&state.pool, "anx_a_vice", "tok_anx_av").await;
    let _b_lead = insert_test_user(&state.pool, "anx_b_lead", "tok_anx_bl").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_al"),
            Json(CreateFactionPayload { name: "AnnexA".into(), color_id: 5, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"),
            Json(CreateFactionPayload { name: "AnnexB".into(), color_id: 25, x: Some(11), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AnnexA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AnnexB'").fetch_one(&state.pool).await.unwrap();

    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_av"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_a).bind(a_vice).execute(&state.pool).await.unwrap();
    (state, addr, fid_a, fid_b, a_lead, a_vice)
}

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
        Json(CessionRequestPayload { from_faction_id: fid_a, mode: "all".into(), spans: vec![] }),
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
                accept: true, expire_if_empty: false, confirmation_token: Some(old_token),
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
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
        Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: Some(token) }),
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
            Path(p2_id), Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None }),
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
            Path(prop_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Path(ab_id), Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None }),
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: false, expire_if_empty: true, confirmation_token: None }),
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
        Json(CessionRespondPayload { accept: false, expire_if_empty: true, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: false, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
            Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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

async fn insert_cession_session(state: &AppState, token: &str, uid: i64, exp: i64) {
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)")
        .bind(hash_session_token(token)).bind(uid).bind(crate::db::now_rfc3339()).bind(exp)
        .execute(&state.pool).await.unwrap();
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

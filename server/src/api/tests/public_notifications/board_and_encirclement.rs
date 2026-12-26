use super::*;

#[tokio::test]
async fn dev_snapshot_replays_single_change_during_compression() {
    let state = Arc::new(AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(1000,500,&vec![1;500000]),MapGenParams::default_with_seed(1),1));
    let ip = "127.0.0.1:12345".parse().unwrap();
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let mut headers = HeaderMap::new();
    headers.insert("x-dev-replay","1".parse().unwrap());
    let req = crate::api::public::DEV_CAPTURE_GATE.scope(gate.clone(),
        board_development_snapshot(ConnectInfo(ip), State(state.clone()), headers.clone()));
    let change = async {
        gate.wait().await;
        {
            let mut b = state.board.write();
            b.set_development_in_place(2,3,2);
            state.record_dev_cell(2,3,2);
            b.set_development_in_place(3,3,3);
            state.record_dev_cell(3,3,3);
        }
        gate.wait().await;
    };
    let (r,()) = tokio::join!(req,change);
    assert_eq!(r.status(),StatusCode::OK);
    assert_eq!(r.headers()["x-snapshot-version"],"0");
    assert_eq!(r.headers()["x-dev-patches"],"[2,[[2,3,2],[3,3,3]]]");
    let full = board_development_snapshot(ConnectInfo(ip), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(full.headers()["x-snapshot-version"],"2");
    assert!(!full.headers().contains_key("x-dev-patches"));
    state.clear_dev_snapshot_cache();
    assert!(state.dev_recent.lock().is_empty());
}

#[tokio::test]
async fn development_snapshot_tracks_same_size_board_generation_on_build_and_hit() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let board = || board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    let dev = || board_development_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    state.persistent_board_generation.store(42, Ordering::Release);
    let old = board().await;
    assert_eq!(old.headers()["x-board-persistent-generation"], "42");
    assert_eq!(dev().await.headers()["x-board-generation"], old.headers()["x-board-generation"]);
    {
        let mut board = state.board.write();
        *board = Board::from_terrain(50, 50, &[1; 2500]);
        state.map_generation.fetch_add(1, Ordering::AcqRel);
        state.persistent_board_generation.store(43, Ordering::Release);
    }
    let fresh = dev().await;
    assert_ne!(fresh.headers()["x-board-generation"], old.headers()["x-board-generation"]);
    let current = board().await;
    assert_eq!(current.headers()["x-board-persistent-generation"], "43");
    for response in [fresh, dev().await] {
        assert_eq!(response.headers()["x-board-persistent-generation"], "43");
        assert_eq!(response.headers()["x-board-generation"], current.headers()["x-board-generation"]);
    }
}

#[tokio::test]
async fn board_cell_api_and_painter_lifecycle_work() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "painter_u1", "tok_p_u1").await;
    let _u2 = insert_test_user(&state.pool, "painter_u2", "tok_p_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 範囲外座標は 400 Bad Request
    let bad = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 100, y: 0 }),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // 勢力設立1マス目に作成者が記録されること
    let res1 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_p_u1"),
        Json(CreateFactionPayload {
            name: "記録藩1".into(),
            color_id: 3,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(res1.status(), StatusCode::CREATED);
    let body1: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res1.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let fid1 = body1["id"].as_i64().unwrap();

    let res2 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_p_u2"),
        Json(CreateFactionPayload {
            name: "記録藩2".into(),
            color_id: 7,
            x: Some(12),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(res2.status(), StatusCode::CREATED);
    let body2: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(res2.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let fid2 = body2["id"].as_i64().unwrap();

    // 認証なし（公開閲覧）で GET /api/board/cell が参照できること
    let cell_resp = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 10, y: 10 }),
    )
    .await;
    assert_eq!(cell_resp.status(), StatusCode::OK);
    let cell_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(cell_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(cell_json["faction_id"], fid1);
    assert_eq!(cell_json["painter_user_id"], u1);
    assert_eq!(cell_json["painter_username"], "painter_u1");

    // 未塗りの空き地は painter_user_id / painter_username が null
    let empty_resp = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 50, y: 50 }),
    )
    .await;
    assert_eq!(empty_resp.status(), StatusCode::OK);
    let empty_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(empty_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(empty_json["faction_id"], 0);
    assert!(empty_json["painter_user_id"].is_null());
    assert!(empty_json["painter_username"].is_null());

    // 勢力1に非中核マス(11,10)を追加（記録あり）し、勢力2へ部分割譲すると記録がクリアされること
    {
        let mut b = state.board.write();
        let idx = b.idx(11, 10);
        b.cells[idx].faction_id = fid1 as u16;
        b.cells[idx].color_id = 3;
        b.cells[idx].layers = 1;
        b.set_painter_in_place(11, 10, u1 as u32);
        b.mark_chunk_dirty(11, 10);
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 2 WHERE id = ?")
        .bind(fid1)
        .execute(&state.pool)
        .await
        .unwrap();

    let prop_resp = propose_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_p_u1"),
        Json(CessionProposePayload {
            target_faction_id: fid2,
            mode: "partial".into(),
            spans: vec![[10, 11, 11]],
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
    let pid = prop_json["id"].as_i64().unwrap();

    let acc_resp = respond_cession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_p_u2"),
        Path(pid),
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None }),
    )
    .await;
    assert_eq!(acc_resp.status(), StatusCode::OK);
    assert_eq!(state.board.read().cells[state.board.read().idx(11, 10)].faction_id, fid2 as u16);
    assert_eq!(state.board.read().painter_at(11, 10), 0);

    // 勢力1解散で (10,10) の記録も 0 にクリアされること
    let dis_resp = dissolve_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_p_u1"),
        Path(fid1),
    )
    .await;
    assert_eq!(dis_resp.status(), StatusCode::OK);
    assert_eq!(state.board.read().painter_at(10, 10), 0);
}

#[tokio::test]
async fn board_snapshot_rejects_stale_version_and_reuses_current_bytes_after_ttl() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(2);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();

    // リフレッシュロック保持中に版を進め、先行リクエストの圧縮完了＋同時到着リクエストのキャッシュ再利用を再現する
    let lock_guard = state.snapshot_refresh_lock.lock().await;
    let state_bg = state.clone();
    let waiter = tokio::spawn(async move {
        board_snapshot(ConnectInfo(addr), State(state_bg), HeaderMap::new()).await
    });
    tokio::task::yield_now().await;
    // 待機中に旧版の圧縮が遅れて完了した場合も現在版だけを返す。
    state.bump_board_version_n(1);
    {
        let mut cache = state.snapshot_cache.write();
        *cache = Some(crate::state::CachedSnapshot {
            version: 0,
            map_generation: 0,
            cache_epoch: state.snapshot_cache_epoch.load(Ordering::Acquire),
            board_width: 100, board_height: 100,
            gz_bytes: axum::body::Bytes::from_static(b"cached-gz"),
            cached_at: std::time::Instant::now(),
        });
    }
    drop(lock_guard);

    let resp = waiter.await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get("x-snapshot-version").unwrap().to_str().unwrap(),
        "1"
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_ne!(body.as_ref(), b"cached-gz");
    let old = std::time::Instant::now() - std::time::Duration::from_secs(5);
    state.snapshot_cache.write().as_mut().unwrap().cached_at = old;
    let second = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(axum::body::to_bytes(second.into_body(), usize::MAX).await.unwrap(), body);
    assert_eq!(state.snapshot_cache.read().as_ref().unwrap().cached_at, old);
}

#[tokio::test]
async fn board_snapshot_allow_stale_returns_consistent_old_version_without_polluting_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(2);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();

    // 初回の現行版(0)をキャッシュさせる
    let initial = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(initial.status(), StatusCode::OK);
    assert_eq!(
        initial.headers().get("x-snapshot-version").unwrap().to_str().unwrap(),
        "0"
    );

    // リフレッシュロック中に版だけ進めた場合でも、allow-stale なしの通常HTTPは最新版を返す
    state.bump_board_version_n(1);
    let fresh = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(fresh.status(), StatusCode::OK);
    assert_eq!(
        fresh.headers().get("x-snapshot-version").unwrap().to_str().unwrap(),
        "1"
    );
    assert!(fresh.headers().get("x-snapshot-stale").is_none());

    // allow-stale 付きで再取得しても現行版がキャッシュに揃っていれば非 stale で返る
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::HeaderName::from_static("x-snapshot-allow-stale"),
        axum::http::HeaderValue::from_static("1"),
    );
    let hit = board_snapshot(ConnectInfo(addr), State(state.clone()), headers).await;
    assert_eq!(hit.status(), StatusCode::OK);
    assert_eq!(
        hit.headers().get("x-snapshot-version").unwrap().to_str().unwrap(),
        "1"
    );
    assert!(hit.headers().get("x-snapshot-stale").is_none());
}

#[tokio::test]
async fn board_snapshot_shares_only_with_waiters_before_capture() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(1000, 500, &vec![1; 500_000]),
        MapGenParams::default_with_seed(2), 1,
    ));
    let request = |n: u8, stale: bool| {
        let addr = SocketAddr::from(([127, 0, 0, n], 12347));
        let mut headers = HeaderMap::new();
        if stale {
            headers.insert("x-snapshot-allow-stale", "1".parse().unwrap());
        }
        Box::pin(board_snapshot(ConnectInfo(addr), State(state.clone()), headers))
    };
    let lock = state.snapshot_refresh_lock.lock().await;
    let mut batch: Vec<_> = (1..=15).map(|n| request(n, true)).collect();
    for req in &mut batch {
        assert!(futures_util::poll!(req.as_mut()).is_pending());
    }
    let mut strict = request(16, false);
    assert!(futures_util::poll!(strict.as_mut()).is_pending());
    drop(lock);
    // 撮影直後の yield まで進め、同じ版のうちに後発要求も登録する。
    assert!(futures_util::poll!(batch[0].as_mut()).is_pending());
    let input = || state.snapshot_input_bytes.load(Ordering::Relaxed);
    assert_eq!(input(), 4_000_000);
    let mut late = request(17, true);
    assert!(futures_util::poll!(late.as_mut()).is_pending());
    {
        let _board = state.board.write();
        state.bump_board_version_n(1);
    }
    let mut total = 0;
    for req in batch {
        let resp = req.await;
        assert_eq!(resp.headers()["x-snapshot-version"], "0");
        assert_eq!(resp.headers()["x-snapshot-stale"], "1");
        total += axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap().len();
    }
    eprintln!("15 snapshots: input={} gzip={total}", input());
    assert_eq!(input(), 4_000_000);
    assert!(state.snapshot_cache.read().is_none());
    for req in [strict, late] {
        let resp = req.await;
        assert_eq!(resp.headers()["x-snapshot-version"], "1");
        assert!(resp.headers().get("x-snapshot-stale").is_none());
    }
    assert_eq!(input(), 8_000_000);

    state.clear_snapshot_cache();
    let mut changed = request(18, true);
    assert!(futures_util::poll!(changed.as_mut()).is_pending());
    {
        let _board = state.board.write();
        state.map_generation.fetch_add(1, Ordering::AcqRel);
        state.bump_board_version_n(1);
    }
    let resp = changed.await;
    assert_eq!(resp.headers()["x-snapshot-version"], "2");
    assert!(resp.headers().get("x-snapshot-stale").is_none());
    assert_eq!(input(), 16_000_000);
}

#[tokio::test]
async fn get_board_cell_reports_encirclement_sea_supply_and_disabled_states() {
    use crate::board::CellEncirclement;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    // 陸塊A (x=2..=6, y=2..=6) と 陸塊B (x=12..=25, y=2..=12)
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 2..=12 {
        for x in 12..=25 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    // 勢力2 の本拠中核 (4,4) + 発進港 (6,4)
    let core_a = board.idx(4, 4);
    let port_a = board.idx(6, 4);
    let bridge_a = board.idx(5, 4);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);
    board.cells[bridge_a].faction_id = 2;
    board.cells[port_a].faction_id = 2;

    // 1) 内陸包囲クラスタ: (20,8) を勢力1 が8近傍完全包囲
    for y in 7..=9 {
        for x in 19..=21 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let inland_target = board.idx(20, 8);
    board.cells[inland_target].faction_id = 2;
    board.cell_encirclement.insert(
        inland_target,
        CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );

    // 2) 沿岸橋頭堡 (12,4): 陸側を勢力1 で塞ぐが発進港(6,4)と同じ海域に接するため海上補給あり
    for y in 3..=5 {
        for x in 12..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let coastal_target = board.idx(12, 4);
    board.cells[coastal_target].faction_id = 2;

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let ip: SocketAddr = "198.51.100.55:12345".parse().unwrap();

    let slots = state.public_cell_diag_sem.available_permits() as u32;
    let permits = state.public_cell_diag_sem.try_acquire_many(slots).unwrap();
    let busy = get_board_cell(
        ConnectInfo(ip), State(Arc::clone(&state)), HeaderMap::new(),
        Query(BoardCellQuery { x: 20, y: 8 }),
    ).await;
    let body = axum::body::to_bytes(busy.into_body(), usize::MAX).await.unwrap();
    let pending: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pending["encirclement_pending"], true);
    assert!(pending["encirclement"].is_null());
    drop(permits);

    // 内陸包囲マス: is_encircled=true, ticks=3, required_ticks=10, capturing_faction_id=1
    let resp1 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 20, y: 8 }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = axum::body::to_bytes(resp1.into_body(), usize::MAX).await.unwrap();
    let json1: serde_json::Value = serde_json::from_slice(&body1).unwrap();
    assert_eq!(json1["encirclement"]["is_encircled"], true);
    assert_eq!(json1["encirclement_pending"], false);
    assert_eq!(json1["encirclement"]["ticks"], 3);
    assert_eq!(json1["encirclement"]["required_ticks"], 10);
    assert_eq!(json1["encirclement"]["capturing_faction_id"], 1);
    assert_eq!(json1["encirclement"]["cluster_size"], 1);
    assert_eq!(json1["encirclement"]["has_sea_supply"], false);

    // 沿岸橋頭堡マス: 海上補給あり (is_encircled=false, has_sea_supply=true)
    let resp2 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = axum::body::to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let json2: serde_json::Value = serde_json::from_slice(&body2).unwrap();
    assert_eq!(json2["encirclement"]["is_encircled"], false);
    assert_eq!(json2["encirclement"]["has_sea_supply"], true);

    state.game_rules.write().supply_cut_abandon_ticks = 0;
    state.cost_config.write().encirclement_attack_discount_pct = 30;
    // 両期限無効・包囲攻撃ボーナス有効時: required_ticks=0, ticks=0 で包囲判定を返す
    state.game_rules.write().encirclement_capture_ticks = 0;
    state.invalidate_factions_cache();
    let resp3 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 20, y: 8 }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3 = axum::body::to_bytes(resp3.into_body(), usize::MAX).await.unwrap();
    let json3: serde_json::Value = serde_json::from_slice(&body3).unwrap();
    assert_eq!(json3["encirclement"]["is_encircled"], true);
    assert_eq!(json3["encirclement"]["ticks"], 0);
    assert_eq!(json3["encirclement"]["required_ticks"], 0);

    // /api/board/encirclement も陥落無効・割引有効時は active_cells に成立包囲セルを返す
    let enc_resp_discount_only = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(enc_resp_discount_only.status(), StatusCode::OK);
    let enc_body_discount_only =
        axum::body::to_bytes(enc_resp_discount_only.into_body(), usize::MAX)
            .await
            .unwrap();
    let enc_json_discount_only: serde_json::Value =
        serde_json::from_slice(&enc_body_discount_only).unwrap();
    let encircled_idx = state.board.read().idx(20, 8);
    assert_eq!(enc_json_discount_only["active_cells"], serde_json::json!([[encircled_idx, 2]]));

    // 包囲陥落・包囲攻撃ボーナスともに無効時: encirclement は null、active_cells は空/省略
    state.cost_config.write().encirclement_attack_discount_pct = 0;
    state.invalidate_factions_cache();
    let resp4 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 20, y: 8 }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::OK);
    let body4 = axum::body::to_bytes(resp4.into_body(), usize::MAX).await.unwrap();
    let json4: serde_json::Value = serde_json::from_slice(&body4).unwrap();
    assert!(json4["encirclement"].is_null());

    let enc_resp_both_off = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(enc_resp_both_off.status(), StatusCode::OK);
    let enc_body_both_off = axum::body::to_bytes(enc_resp_both_off.into_body(), usize::MAX)
        .await
        .unwrap();
    let enc_json_both_off: serde_json::Value = serde_json::from_slice(&enc_body_both_off).unwrap();
    assert!(enc_json_both_off.get("active_cells").is_none());
    assert_eq!(enc_json_both_off["supply_cut_cells"], serde_json::json!([]));
}

#[tokio::test]
async fn encirclement_port_seas_cache_hits_and_owner_mismatch_guards_toctou() {
    use crate::board::{
        inspect_cell_encirclement_with_port_seas, CellEncirclementDiagnosis,
    };
    use std::collections::HashSet;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
        for x in 12..=18 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);
    let core_a = board.idx(4, 4);
    let bridge_a = board.idx(5, 4);
    let port_a = board.idx(6, 4);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);
    board.cells[bridge_a].faction_id = 2;
    board.cells[port_a].faction_id = 2;

    // 陸塊B の橋頭堡 (12,4) を勢力1 が陸側から塞ぐ
    for y in 3..=5 {
        for x in 12..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let beach = board.idx(12, 4);
    board.cells[beach].faction_id = 2;

    // TOCTOU ガード: 実際の所有者は勢力2だが、expected_owner が勢力3なら非包囲を返す
    let enemies_of_3: HashSet<u16> = [1u16].into_iter().collect();
    let mismatch_diag = inspect_cell_encirclement_with_port_seas(
        &board,
        12,
        4,
        3,
        &enemies_of_3,
        5,
        |_| Arc::new(HashSet::new()),
        None,
    );
    assert_eq!(mismatch_diag, CellEncirclementDiagnosis::not_encircled(5));

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let ip: SocketAddr = "198.51.100.56:12345".parse().unwrap();
    let resp1 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let cached_arc1 = {
        let g = state
            .faction_port_seas_cache
            .get(&2)
            .expect("勢力別発進港キャッシュが作成されるべき");
        Arc::clone(&g.value().4)
    };

    // 同一盤面バージョンでの 2 回目はキャッシュの同じ Arc を再利用する
    let resp2 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let cached_arc2 = {
        let g = state.faction_port_seas_cache.get(&2).unwrap();
        Arc::clone(&g.value().4)
    };
    assert!(Arc::ptr_eq(&cached_arc1, &cached_arc2));

    // 色変更等の所有・中核不変の盤面バージョン進行や無関係な勢力の塗りでは発進港キャッシュが再利用される
    state.bump_board_version_n(1);
    state.bump_encirclement_port_seas_for_factions(&[1]);
    let resp3 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let cached_arc3 = {
        let g = state.faction_port_seas_cache.get(&2).unwrap();
        Arc::clone(&g.value().4)
    };
    assert!(Arc::ptr_eq(&cached_arc1, &cached_arc3));

    // 対象勢力の発進港バージョン進行時は再構築される
    state.bump_encirclement_port_seas_for_factions(&[2]);
    let resp4 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp4.status(), StatusCode::OK);
    let cached_arc4 = {
        let g = state.faction_port_seas_cache.get(&2).unwrap();
        Arc::clone(&g.value().4)
    };
    assert!(!Arc::ptr_eq(&cached_arc1, &cached_arc4));

    // 全体の発進港バージョン進行時も再構築される
    state.bump_encirclement_port_seas_version();
    let resp5 = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp5.status(), StatusCode::OK);
    let cached_arc5 = {
        let g = state.faction_port_seas_cache.get(&2).unwrap();
        Arc::clone(&g.value().4)
    };
    assert!(!Arc::ptr_eq(&cached_arc4, &cached_arc5));
}

async fn encirclement_fixture() -> (Arc<AppState>, SocketAddr, usize, usize) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1と2の戦争で (5,6) を完全包囲する
    for y in 5..=7usize {
        for x in 4..=6usize {
            let idx = board.idx(x, y);
            if x == 5 && y == 6 {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
            }
        }
    }
    let idx1 = board.idx(5, 6);
    board.cell_encirclement.insert(
        idx1,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );
    // 戦争のない勢力3の孤立マス (20,20) は補給切れとして supply_cut_cells に分離される
    let idx_sc = board.idx(20, 20);
    board.cells[idx_sc].faction_id = 3;
    board.cells[idx_sc].layers = 1;
    board.cell_encirclement.insert(
        idx_sc,
        crate::board::CellEncirclement {
            owner_faction_id: 3,
            ticks: 2,
        },
    );
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026'), (3, 1, 'C', 3, 3, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at)
         VALUES (1, 1, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let ip: SocketAddr = "198.51.100.77:12345".parse().unwrap();

    (state, ip, idx1, idx_sc)
}

#[tokio::test]
async fn stale_paint_skips_copy_and_releases_reader() {
    let (state, ip, _, _) = encirclement_fixture().await;
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let read = || get_board_encirclement(ConnectInfo(ip), State(state.clone()), HeaderMap::new());
    let first = crate::api::public::ENCIRCLEMENT_READ_GATE.scope(gate.clone(), read());
    let update = async {
        gate.wait().await;
        state.bump_board_version_n(1);
        gate.wait().await;
    };
    let (first, (), second) = tokio::join!(biased; first, update, read());
    assert_eq!(first.status(),StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(second.status(),StatusCode::OK);
    assert_eq!(state.encirclement_copies.load(std::sync::atomic::Ordering::Relaxed),1);
    let bytes = |r: axum::response::Response| axum::body::to_bytes(r.into_body(),usize::MAX);
    assert_eq!(bytes(second).await.unwrap(),bytes(read().await).await.unwrap());
}

#[tokio::test]
async fn get_board_encirclement_rejects_war_read_before_ceasefire() {
    let (state, ip, idx, _) = encirclement_fixture().await;
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let request = crate::api::public::ENCIRCLEMENT_READ_GATE.scope(
        gate.clone(),
        get_board_encirclement(ConnectInfo(ip), State(state.clone()), HeaderMap::new()),
    );
    let ceasefire = async {
        gate.wait().await;
        sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1")
            .execute(&state.pool).await.unwrap();
        state.invalidate_diplomacy_cache();
        state.board.write().cell_encirclement.get_mut(&idx).unwrap().ticks = 4;
        state.bump_board_version_n(1);
        gate.wait().await;
    };
    let (resp, ()) = tokio::join!(request, ceasefire);
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(state.encirclement_cache.read().is_none());
    assert_eq!(state.encirclement_copies.load(std::sync::atomic::Ordering::Relaxed), 0);
    let retry = get_board_encirclement(ConnectInfo(ip), State(state), HeaderMap::new()).await;
    assert_eq!(retry.status(), StatusCode::OK);
    let body = axum::body::to_bytes(retry.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["board_version"], 1);
    assert_eq!(json["cells"], serde_json::json!([]));
}

#[tokio::test]
async fn get_board_encirclement_returns_sparse_cells_and_caches_until_invalidated() {
    let (state, ip, idx1, idx_sc) = encirclement_fixture().await;
    let resp1 = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1 = axum::body::to_bytes(resp1.into_body(), usize::MAX).await.unwrap();
    let json1: serde_json::Value = serde_json::from_slice(&body1).unwrap();
    assert_eq!(json1["board_version"], serde_json::json!(0));
    assert_eq!(json1["cells"], serde_json::json!([[idx1, 2, 3]]));
    assert_eq!(json1["supply_cut_cells"], serde_json::json!([[idx_sc, 3, 2]]));
    assert_eq!(json1["supply_cut_abandon_ticks"], serde_json::json!(10));

    // キャッシュ有効期間中は board を直接書き換えてもキャッシュ済み応答が返る
    {
        let mut b = state.board.write();
        b.cell_encirclement.insert(
            idx1,
            crate::board::CellEncirclement {
                owner_faction_id: 2,
                ticks: 4,
            },
        );
    }
    let resp2 = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = axum::body::to_bytes(resp2.into_body(), usize::MAX).await.unwrap();
    let json2: serde_json::Value = serde_json::from_slice(&body2).unwrap();
    assert_eq!(json2["cells"], serde_json::json!([[idx1, 2, 3]]));

    // キャッシュ無効化後は最新の board_version と値が返る
    state.bump_board_version_n(2);
    state.invalidate_factions_cache();
    let resp3 = get_board_encirclement(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3 = axum::body::to_bytes(resp3.into_body(), usize::MAX).await.unwrap();
    let json3: serde_json::Value = serde_json::from_slice(&body3).unwrap();
    assert_eq!(json3["board_version"], serde_json::json!(2));
    assert_eq!(json3["cells"], serde_json::json!([[idx1, 2, 4]]));
}

#[tokio::test]
async fn rectangular_map_regenerate_snapshot_and_status_headers() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:41000".parse().unwrap();

    state.cache_admin_session(
        "adm_rect_tok".to_string(),
        "admin".to_string(),
        chrono::Utc::now().timestamp() + 3600,
    ).await;
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_rect_tok"));

    // 1000x500 マップを再生成
    let regen_resp = admin::admin_regenerate_map(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        headers.clone(),
        Json(admin::AdminRegenerateMapPayload {
            entity_generation: Some(state.current_entity_generation().await.unwrap()),
            width: 1000,
            height: 500,
            land_ratio_pct: 40,
            continent_ratio_pct: 80,
            max_island_count: Some(5),
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed: Some(98765),
            require_empty_users: false,
        }),
    )
    .await;
    assert_eq!(regen_resp.status(), StatusCode::OK);
    let regen_body = axum::body::to_bytes(regen_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let regen_json: serde_json::Value = serde_json::from_slice(&regen_body).unwrap();
    assert_eq!(regen_json["board_width"], 1000);
    assert_eq!(regen_json["board_height"], 500);

    // GET /api/season/status に board_width / board_height が含まれること
    let status_resp = public::season_status(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status_body = axum::body::to_bytes(status_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_json: serde_json::Value = serde_json::from_slice(&status_body).unwrap();
    assert_eq!(status_json["board_width"], 1000);
    assert_eq!(status_json["board_height"], 500);

    // GET /api/board/snapshot に X-Board-Width / X-Board-Height ヘッダが付与されること
    let snap_resp = public::board_snapshot(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(snap_resp.status(), StatusCode::OK);
    assert!(snap_resp.headers().get("x-board-size").is_none());
    assert_eq!(
        snap_resp.headers().get("x-board-width").and_then(|v| v.to_str().ok()),
        Some("1000")
    );
    assert_eq!(
        snap_resp.headers().get("x-board-height").and_then(|v| v.to_str().ok()),
        Some("500")
    );
}

#[tokio::test]
async fn get_board_cell_skips_support_query_when_not_encircled_inland_or_own_sea_supply() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let size = 50usize;
    let mut terrain = vec![0u8; size * size];
    for y in 2..=6 {
        for x in 2..=6 {
            terrain[y * size + x] = 1;
        }
    }
    for y in 2..=12 {
        for x in 12..=25 {
            terrain[y * size + x] = 1;
        }
    }
    let mut board = Board::from_terrain(size, size, &terrain);

    // 勢力2 の中核 (4,4) + 隣接非中核 (5,4) + 発進港 (6,4)
    let core_a = board.idx(4, 4);
    let bridge_a = board.idx(5, 4);
    let port_a = board.idx(6, 4);
    board.cells[core_a].faction_id = 2;
    board.cells[core_a].set_core(true);
    board.cells[bridge_a].faction_id = 2;
    board.cells[port_a].faction_id = 2;

    // 2マス先が中核に接続するクラスタ（O(1) 短絡は通過し BFS で非包囲確定）
    // (15,7) の8近傍を勢力1 と勢力2 非中核 (16,7) で囲み、(17,7) を勢力2 中核にする
    for y in 6..=8 {
        for x in 14..=16 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let far_core_target = board.idx(15, 7);
    let far_core_bridge = board.idx(16, 7);
    let far_core = board.idx(17, 7);
    board.cells[far_core_target].faction_id = 2;
    board.cells[far_core_bridge].faction_id = 2;
    board.cells[far_core].faction_id = 2;
    board.cells[far_core].set_core(true);

    // 内陸包囲: (20,8) を勢力1 が8近傍完全包囲
    for y in 7..=9 {
        for x in 19..=21 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let inland_target = board.idx(20, 8);
    board.cells[inland_target].faction_id = 2;

    // 沿岸＋自勢力発進港あり: (12,4)
    for y in 3..=5 {
        for x in 12..=13 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
        }
    }
    let coastal_target = board.idx(12, 4);
    board.cells[coastal_target].faction_id = 2;

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // support::for_faction が実行されたら必ず DB エラーになるよう alliance_members を削除する
    sqlx::query("DROP TABLE alliance_members")
        .execute(&state.pool)
        .await
        .unwrap();

    let ip: SocketAddr = "198.51.100.77:12345".parse().unwrap();

    // 1) 中核隣接マス (5,4): O(1) 短絡によりセマフォ枯渇時でも pending=false かつ support 未照会
    let slots = state.public_cell_diag_sem.available_permits() as u32;
    let permits = state.public_cell_diag_sem.try_acquire_many(slots).unwrap();
    let resp_adj = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 5, y: 4 }),
    )
    .await;
    assert_eq!(resp_adj.status(), StatusCode::OK);
    let body_adj = axum::body::to_bytes(resp_adj.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_adj: serde_json::Value = serde_json::from_slice(&body_adj).unwrap();
    assert_eq!(json_adj["encirclement_pending"], false);
    assert!(json_adj["encirclement"].is_null());
    drop(permits);

    // 2) 中核へ間接接続するマス (15,7): BFS で非包囲確定し support 未照会
    let resp_bfs = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 15, y: 7 }),
    )
    .await;
    assert_eq!(resp_bfs.status(), StatusCode::OK);
    let body_bfs = axum::body::to_bytes(resp_bfs.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_bfs: serde_json::Value = serde_json::from_slice(&body_bfs).unwrap();
    assert_eq!(json_bfs["encirclement_pending"], false);
    assert!(json_bfs["encirclement"].is_null());

    // 3) 内陸包囲マス (20,8): 海上補給不可のため support 未照会で包囲確定
    let resp_inland = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 20, y: 8 }),
    )
    .await;
    assert_eq!(resp_inland.status(), StatusCode::OK);
    let body_inland = axum::body::to_bytes(resp_inland.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_inland: serde_json::Value = serde_json::from_slice(&body_inland).unwrap();
    assert_eq!(json_inland["encirclement"]["is_encircled"], true);
    assert_eq!(json_inland["encirclement"]["has_sea_supply"], false);

    // 4) 沿岸＋自勢力発進港ありマス (12,4): 自勢力発進港で確定し support 未照会
    let resp_own_port = get_board_cell(
        ConnectInfo(ip),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 12, y: 4 }),
    )
    .await;
    assert_eq!(resp_own_port.status(), StatusCode::OK);
    let body_own_port = axum::body::to_bytes(resp_own_port.into_body(), usize::MAX)
        .await
        .unwrap();
    let json_own_port: serde_json::Value = serde_json::from_slice(&body_own_port).unwrap();
    assert_eq!(json_own_port["encirclement"]["is_encircled"], false);
    assert_eq!(json_own_port["encirclement"]["has_sea_supply"], true);
}

#[tokio::test]
async fn get_cell_meta_includes_board_snapshot_metadata() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let uid = insert_test_user(&state.pool, "cell_meta_u", "tok_cell_meta").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cell_meta"),
            Json(CreateFactionPayload {
                name: "セル詳細国".into(),
                color_id: 2,
                x: Some(12),
                y: Some(13),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE leader_user_id = ?")
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let resp = get_board_cell(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(BoardCellQuery { x: 12, y: 13 }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(json["season_id"], 1);
    assert_eq!(json["map_generation"], state.map_generation.load(Ordering::Acquire));
    assert_eq!(json["x"], 12);
    assert_eq!(json["y"], 13);
    assert_eq!(json["faction_id"], fid);
    assert_eq!(json["is_core"], true);
    assert_eq!(json["painter_username"], "cell_meta_u");
}

#[tokio::test]
async fn get_board_cell_uses_connected_cluster_max_elapsed_ticks() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    // 勢力1の孤立2マス: (10,10) だけが 9/10 を保持し、隣接する新マス (11,10) は個別記録なし
    let existing = board.idx(10, 10);
    let added = board.idx(11, 10);
    board.cells[existing].faction_id = 1;
    board.cells[existing].layers = 1;
    board.cells[added].faction_id = 1;
    board.cells[added].layers = 1;
    board.cell_encirclement.insert(
        existing,
        crate::board::CellEncirclement {
            owner_faction_id: 1,
            ticks: 9,
        },
    );
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:41201".parse().unwrap();

    let resp = get_board_cell(
        ConnectInfo(addr),
        State(state),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 11, y: 10 }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(json["supply_status"], "supply_cut");
    assert_eq!(json["supply_elapsed_ticks"], 9);
    assert_eq!(json["supply_limit_ticks"], 10);
    assert!(json["encirclement"].is_null());
}

#[tokio::test]
async fn get_board_cell_reports_sea_supply_independently_of_mixed_independent_enemies() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut terrain = vec![1u8; 50 * 50];
    // y=2 のみ海にして、沿岸 (10,3) と対岸 (20,1) を同一海域で結ぶ
    for x in 0..50usize {
        terrain[2 * 50 + x] = 0;
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    // 勢力2の沿岸 (10,3) を、独立した敵勢力1と敵勢力3で囲う
    let target = board.idx(10, 3);
    board.cells[target].faction_id = 2;
    board.cells[target].layers = 1;
    for (x, y, fid) in [
        (9, 3, 1),
        (11, 3, 3),
        (9, 4, 1),
        (10, 4, 1),
        (11, 4, 3),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].layers = 1;
    }
    // 対岸 (20,1) に参戦同盟国(4)の中核（発進港）を配置
    let ally_port = board.idx(20, 1);
    board.cells[ally_port].faction_id = 4;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    for (id, name, color) in [(1i64, "E1", 1i64), (2, "DEF", 2), (3, "E3", 3), (4, "ALLY", 4)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(name)
        .bind(color)
        .bind(id)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, 'DEF_ALLY', 4)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (100, 1, 10, 2), (101, 1, 10, 4)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    // 戦役1: E1(1) vs DEF(2), ALLY(4)（共同参戦）
    // 戦役2: E3(3) vs DEF(2)（独立した敵）
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at, war_id)
         VALUES (1, 1, 2, ?, 1), (1, 1, 4, ?, 1), (1, 2, 3, ?, 2)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, seat, attacking, joined)
         VALUES (1, 1, 'E1', NULL, 1, 1), (1, 2, 'DEF', 100, 0, 1), (1, 4, 'ALLY', 101, 0, 1),
                (2, 3, 'E3', NULL, 1, 1), (2, 2, 'DEF', NULL, 0, 1)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let addr: SocketAddr = "127.0.0.1:41202".parse().unwrap();
    // 1) 参戦同盟港あり＋独立敵混在: 非包囲かつ has_sea_supply=true、補給状態も normal
    let resp_ally = get_board_cell(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 10, y: 3 }),
    )
    .await;
    assert_eq!(resp_ally.status(), StatusCode::OK);
    let json_ally: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp_ally.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(json_ally["encirclement"]["is_encircled"], false);
    assert_eq!(json_ally["encirclement"]["has_sea_supply"], true);
    assert_eq!(json_ally["supply_status"], "normal");

    // 港を持つ勢力4の利益が勢力3へ上納される。障害中に開発度を変えて復旧後の再集計も確認。
    sqlx::query("INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                 VALUES (1, 3, 4, '2026')")
        .execute(&state.pool).await.unwrap();
    state.board.write().cell_development[ally_port] = 3;
    let accounts = || crate::api::admin_debug::build_admin_debug_accounts_snapshot(&state);
    let (_, _, _, before) = accounts().await.unwrap();
    assert_eq!(before.iter().find(|f| f.id == 4).unwrap().settlement_tribute_delta, -25);
    assert_eq!(before.iter().find(|f| f.id == 3).unwrap().settlement_tribute_delta, 25);

    // SQLite 読み取り終了と盤面集計の間に開発確定を挟む。
    sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(4,'ally_dev','h',30,4,?)")
        .bind(&now).execute(&state.pool).await.unwrap();
    let gate = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    let read = crate::api::admin_debug::AFTER_ACCOUNT_READ.scope(gate.clone(), accounts());
    let change = async {
        gate.0.notified().await;
        let _action = state.action_mutex.lock().await;
        sqlx::query("UPDATE users SET ap=0 WHERE faction_id=4").execute(&state.pool).await.unwrap();
        state.board.write().cell_development[ally_port] = 4;
        state.dev_snapshot_version.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        gate.1.notify_one();
    };
    let (mixed, ()) = tokio::join!(read, change);
    assert_eq!(mixed.err().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);

    // 外交照会だけが失敗した場合、共同参戦港なしと誤診断しない。
    sqlx::query("ALTER TABLE protectorates RENAME TO unavailable_protectorates")
        .execute(&state.pool).await.unwrap();
    let cell = || get_board_cell(ConnectInfo(addr), State(Arc::clone(&state)),
        HeaderMap::new(), Query(BoardCellQuery { x: 10, y: 3 }));
    assert!(cell().await.status().is_server_error());
    assert!(accounts().await.is_err());
    state.board.write().cell_development[ally_port] = 4;
    sqlx::query("ALTER TABLE unavailable_protectorates RENAME TO protectorates")
        .execute(&state.pool).await.unwrap();
    let (_, _, _, after) = accounts().await.unwrap();
    let ally = after.iter().find(|f| f.id == 4).unwrap();
    assert_eq!((ally.settlement_tribute_delta, ally.settlement_net), (-50, 50));
    assert_eq!(after.iter().find(|f| f.id == 3).unwrap().settlement_tribute_delta, 50);
    let response = cell().await;
    assert_eq!(response.status(), StatusCode::OK);
    let restored: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(restored["encirclement"]["has_sea_supply"], true);
    assert_eq!(restored["supply_status"], "normal");

    // 2) 自国港あり＋独立敵混在: 非包囲かつ has_sea_supply=true、補給状態も normal
    {
        let mut b = state.board.write();
        b.cells[ally_port].faction_id = 0;
        b.cells[ally_port].set_core(false);
        b.mark_chunk_dirty(20, 1);
        let own_port = b.idx(25, 1);
        b.cells[own_port].faction_id = 2;
        b.cells[own_port].layers = 1;
        b.cells[own_port].set_core(true);
        b.mark_chunk_dirty(25, 1);
    }
    state.bump_encirclement_port_seas_version();
    let resp_own = get_board_cell(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 10, y: 3 }),
    )
    .await;
    let json_own: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp_own.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(json_own["encirclement"]["is_encircled"], false);
    assert_eq!(json_own["encirclement"]["has_sea_supply"], true);
    assert_eq!(json_own["supply_status"], "normal");

    // 3) 有効な港なし＋独立敵混在: 包囲ではない(encirclement=null)が補給状態は supply_cut
    {
        let mut b = state.board.write();
        let own_port = b.idx(25, 1);
        b.cells[own_port].faction_id = 0;
        b.cells[own_port].set_core(false);
        b.mark_chunk_dirty(25, 1);
    }
    state.bump_encirclement_port_seas_version();
    let resp_none = get_board_cell(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Query(BoardCellQuery { x: 10, y: 3 }),
    )
    .await;
    let json_none: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp_none.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert!(json_none["encirclement"].is_null());
    assert_eq!(json_none["supply_status"], "supply_cut");
}

#[tokio::test]
async fn adjacent_core_cell_requires_wars_but_not_protectorates() {
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for i in (100_000..500_000).step_by(2003) {
        board.cells[i].faction_id = 1;
        board.cells[i].layers = 1;
    }
    // 中核隣接でも旧中核割増のため交戦情報は必要。保護関係は不要。
    for x in [10, 11] {
        let idx = board.idx(x, if x == 10 { 9 } else { 10 });
        board.cells[idx].faction_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(x == 10);
        board.cell_development[idx] = 1;
        if x == 11 {
            board.cells[idx].old_core_faction = 2;
            board.cells[idx].set_old_core_ttl(3);
        }
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let cell = || get_board_cell(
        ConnectInfo("127.0.0.1:41204".parse().unwrap()),
        State(Arc::clone(&state)), HeaderMap::new(), Query(BoardCellQuery { x: 11, y: 10 }),
    );
    sqlx::query("WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<5001)
        INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) SELECT 1,i,i+5000,'now' FROM n")
        .execute(&state.pool).await.unwrap();
    assert!(crate::db::wars::load_active_enemy_fids(&state.pool, 1, 1).await.unwrap().is_empty());
    sqlx::query("ALTER TABLE diplomacy_wars RENAME TO unavailable_wars")
        .execute(&state.pool).await.unwrap();
    assert_eq!(cell().await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("ALTER TABLE unavailable_wars RENAME TO diplomacy_wars")
        .execute(&state.pool).await.unwrap();
    sqlx::query("ALTER TABLE protectorates RENAME TO unavailable_protectorates")
        .execute(&state.pool).await.unwrap();
    let resp = cell().await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(body["settlement_upkeep"], 1);
    assert_eq!(body["settlement_income"], 0);
    assert_eq!(body["supply_status"], "normal");
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'now')")
        .execute(&state.pool).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(cell().await.into_body(), usize::MAX).await.unwrap(),
    ).unwrap();
    assert_eq!(body["settlement_upkeep"], 2);
    assert_eq!(state.detail_snapshots.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn overseas_detail_rejects_port_loss_and_creation_after_snapshot() {
    let pool = init_memory_db().await.unwrap();
    let mut terrain = vec![1u8; 50 * 50];
    terrain[100..150].fill(0);
    let mut board = Board::from_terrain(50, 50, &terrain);
    let port = board.idx(20, 1);
    let island = board.idx(10, 3);
    for idx in [port, island] {
        board.cells[idx].faction_id = 2;
        board.cells[idx].layers = 1;
    }
    board.cells[port].set_core(true);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr: SocketAddr = "127.0.0.1:41211".parse().unwrap();
    use crate::api::public::{DETAIL_BEFORE_READ, DETAIL_BEFORE_COPY};
    use std::sync::atomic::Ordering;
    let request = || get_board_cell(ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
        Query(BoardCellQuery { x: 10, y: 3 }));
    for stage in [&DETAIL_BEFORE_READ, &DETAIL_BEFORE_COPY] {
        for change in 0..3 {
            let other = state.clone();
            let gate = Arc::new(move || {
                let mut board = other.board.write();
                match change {
                    0 => {
                        board.cells[port].color_id ^= 1;
                        other.bump_board_version_n(1);
                    }
                    1 => {
                        board.cell_development[port] += 1;
                        other.dev_snapshot_version.fetch_add(1, Ordering::Release);
                    }
                    _ => { other.diplomacy_cache_epoch.fetch_add(1, Ordering::Release); }
                }
            });
            assert_eq!(stage.scope(gate, request()).await.status(), StatusCode::CONFLICT);
            assert_eq!(state.detail_snapshots.load(Ordering::Relaxed), 0);
        }
    }
    let response_json = |response: axum::response::Response| async move {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65_536).await.unwrap();
        (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap())
    };
    // 距離10は既定料金でも加算なし。距離を求めない経路でも全応答が一致する。
    let (status, detailed) = response_json(request().await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state.detail_snapshots.load(Ordering::Relaxed), 1);
    state.cost_config.write().core_distance_rate = 0.0;
    let (status, flat) = response_json(request().await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(flat, detailed);
    for next in [false, true] {
        let other = state.clone();
        let gate = Arc::new(move || {
            let mut board = other.board.write();
            board.cells[port].set_core(next);
            other.bump_board_version_n(1);
        });
        let resp = crate::api::public::DETAIL_GATE.scope(gate, get_board_cell(
            ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
            Query(BoardCellQuery { x: 10, y: 3 }),
        )).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }
}

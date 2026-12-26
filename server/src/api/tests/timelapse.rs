use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

#[tokio::test]
async fn admin_capture_timelapse_completes_even_when_future_cancelled() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let now = crate::db::now_rfc3339();
    let expires_at_dt = chrono::Utc::now() + chrono::Duration::seconds(ADMIN_SESSION_TTL_SECS);
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("cancel_tl_admin_tok"))
    .bind("admin")
    .bind(&now)
    .bind(expires_at_dt.timestamp())
    .execute(&state.pool)
    .await
    .unwrap();
    // セッションをキャッシュへ載せ、resolve_admin が即座に完了して run_uncancellable_mutation へ到達できるようにする
    assert_eq!(
        state.resolve_active_admin_session("cancel_tl_admin_tok").await.unwrap().as_deref(),
        Some("admin")
    );

    // action_mutex を握った状態で admin_capture_timelapse を起動し、spawn 後に Future を drop する
    let action_guard = state.action_mutex.lock().await;
    {
        let mut adm_headers = HeaderMap::new();
        adm_headers.insert("x-admin-token", HeaderValue::from_static("cancel_tl_admin_tok"));
        let fut = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), adm_headers);
        tokio::pin!(fut);
        let _ = tokio::time::timeout(std::time::Duration::from_millis(20), &mut fut).await;
    }
    drop(action_guard);

    // バックグラウンド完走を待ち、DB と LastTimelapseState の両方が整合して更新されることを確認
    let mut frame_count: i64 = 0;
    for _ in 0..100 {
        frame_count = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        if frame_count > 0 && state.timelapse_write_lock.lock().await.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(frame_count, 1, "切断後もタイムラプスフレームがDBへ保存されること");
    assert!(
        state.timelapse_write_lock.lock().await.is_some(),
        "切断後もメモリ上の直前フレーム状態が整合して更新されること"
    );
}

#[tokio::test]
async fn admin_capture_timelapse_enforces_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = crate::db::now_rfc3339();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_tl_cd"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_tl_cd"));

    // 撮影開始を待つ間に別の盤面へ切り替わっても、新しい盤面のフレームを作らない。
    let mut guarded = adm_headers.clone();
    let generation = state.current_entity_generation().await.unwrap();
    guarded.insert("x-expected-entity-generation", generation.parse().unwrap());
    let action_guard = state.action_mutex.lock().await;
    let pending = tokio::spawn(admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), guarded));
    tokio::time::timeout(std::time::Duration::from_secs(5), state.wait_for_admin_lock_waits(1))
        .await.unwrap();
    state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    drop(action_guard);
    assert_eq!(pending.await.unwrap().status(), StatusCode::CONFLICT);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(count, 0);
    assert!(state.timelapse_manual_cooldown.lock().is_none());

    // 保存待ちの間に盤面世代が変わった場合、成功扱いせず即時再撮影を許す。
    let guard = state.timelapse_write_lock.lock().await;
    let previous = state.timelapse_capture_seq.load(std::sync::atomic::Ordering::Acquire);
    let pending = tokio::spawn(admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), adm_headers.clone()));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.timelapse_capture_seq.load(std::sync::atomic::Ordering::Acquire) == previous {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    drop(guard);
    assert_eq!(pending.await.unwrap().status(), StatusCode::CONFLICT);

    let mut guarded = adm_headers.clone();
    let generation = state.current_entity_generation().await.unwrap();
    guarded.insert("x-expected-entity-generation", generation.parse().unwrap());
    let first = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), guarded).await;
    assert_eq!(first.status(), StatusCode::OK);

    let second = admin_capture_timelapse(ConnectInfo(addr), State(state.clone()), adm_headers).await;
    assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn timelapse_frames_preserves_extinct_and_deleted_faction_history_and_clears_on_reset() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(5);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "tl_u1", "tok_tl1").await;
    let u2 = insert_test_user(&state.pool, "tl_u2", "tok_tl2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let c1 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl1"),
        Json(CreateFactionPayload { name: "滅亡履歴国".into(), color_id: 7, x: Some(99), y: Some(7), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(c1.status(), StatusCode::CREATED);
    let f1_id: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '滅亡履歴国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let c2 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl2"),
        Json(CreateFactionPayload { name: "削除前旧名".into(), color_id: 9, x: Some(99), y: Some(9), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(c2.status(), StatusCode::CREATED);
    let f2_id: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '削除前旧名'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 管理者による改名・メンバーによる色変更後にそれぞれ解散・削除しても最新の名・色が残ること
    let now = Utc::now().to_rfc3339();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_tl"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_tl"));

    let cur_gen = state.current_entity_generation().await.unwrap();
    let cur_season = state.current_season_id();
    let rename_res = admin_rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(f2_id),
        Json(AdminRenameFactionPayload {
            name: "改名後削除国".into(),
            expected_season_id: Some(cur_season),
            entity_generation: cur_gen,
            expected_name: Some("削除前旧名".into()),
        }),
    )
    .await;
    assert_eq!(rename_res.status(), StatusCode::OK);

    let color_res = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl1"),
        Path(f1_id),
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
    assert_eq!(color_res.status(), StatusCode::OK);

    // f1 は解散（滅亡相当）、f2 は管理者削除
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::dissolve_faction_in_tx(&mut tx, 1, f1_id)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let del_payload = delete_faction_payload(&state, f2_id).await;
    let del_res = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(f2_id),
        del_payload,
    )
    .await;
    assert_eq!(del_res.status(), StatusCode::OK);
    let _ = (u1, u2);

    let tl_res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(tl_res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(tl_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let factions = json["factions"].as_array().unwrap();
    assert!(factions.iter().any(|f| {
        f["id"] == f1_id && f["name"] == "滅亡履歴国" && f["color_id"] == 15
    }));
    assert!(factions.iter().any(|f| {
        f["id"] == f2_id && f["name"] == "改名後削除国" && f["color_id"] == 9
    }));

    // マップ再生成時は同シーズンの履歴がクリアされること
    state
        .regenerate_map(MapGenParams::default_with_seed(6))
        .await
        .unwrap();
    let hist_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_history WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(hist_cnt, 0);
    let tl_name_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_faction_names WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(tl_name_cnt, 0);
}

#[tokio::test]
async fn timelapse_frames_and_bundle_include_historical_faction_names_across_renames() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(5);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "tl_ren_u1", "tok_tl_ren_u1").await;
    let u2 = insert_test_user(&state.pool, "tl_ren_u2", "tok_tl_ren_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let r1 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl_ren_u1"),
        Json(CreateFactionPayload {
            name: "旧織田家".into(),
            color_id: 5,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r1.status(), StatusCode::CREATED);
    let f1_id: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧織田家'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let r2 = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl_ren_u2"),
        Json(CreateFactionPayload {
            name: "不変武田家".into(),
            color_id: 9,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(r2.status(), StatusCode::CREATED);
    let f2_id: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '不変武田家'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let _ = (u1, u2);

    // フレーム1: 旧織田家・不変武田家
    state.capture_timelapse_frame(1).await.unwrap();

    // 勢力1を改名
    let ren_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl_ren_u1"),
        Path(f1_id),
        Json(RenameFactionPayload {
            name: "新豊臣家".into(),
            expected_name: Some("旧織田家".into()),
        }),
    )
    .await;
    assert_eq!(ren_res.status(), StatusCode::OK);

    // フレーム2: 新豊臣家・不変武田家
    state.capture_timelapse_frame(2).await.unwrap();

    let tl_res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(tl_res.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(tl_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let frames = json["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);
    let frame1_id = frames[0]["id"].as_i64().unwrap();
    let frame2_id = frames[1]["id"].as_i64().unwrap();

    let factions = json["factions"].as_array().unwrap();
    let f1 = factions.iter().find(|f| f["id"] == f1_id).unwrap();
    assert_eq!(f1["name"], "新豊臣家");
    let hist1 = f1["name_history"].as_array().unwrap();
    assert_eq!(hist1.len(), 2);
    assert_eq!(hist1[0]["from_frame_id"], frame1_id);
    assert_eq!(hist1[0]["name"], "旧織田家");
    assert_eq!(hist1[1]["from_frame_id"], frame2_id);
    assert_eq!(hist1[1]["name"], "新豊臣家");

    // 改名していない勢力は name_history が省略される
    let f2 = factions.iter().find(|f| f["id"] == f2_id).unwrap();
    assert_eq!(f2["name"], "不変武田家");
    assert!(f2.get("name_history").is_none());

    // TLB1 バンドルにも同じ name_history が含まれること
    let bundle_res = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(bundle_res.status(), StatusCode::OK);
    let bundle_bytes = axum::body::to_bytes(bundle_res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bundle_bytes[0..4], b"TLB1");
    let header_len = u32::from_le_bytes(bundle_bytes[4..8].try_into().unwrap()) as usize;
    let header_json: serde_json::Value =
        serde_json::from_slice(&bundle_bytes[8..8 + header_len]).unwrap();
    let bf1 = header_json["factions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == f1_id)
        .unwrap();
    assert_eq!(bf1["name_history"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn get_timelapse_frame_returns_404_for_missing_or_other_season_and_headers_when_present() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(6);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let addr: SocketAddr = "127.0.0.1:12350".parse().unwrap();

    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 10, 0, 50, 50, ?, ?), (2, 9, 0, 50, 50, X'1f8b', ?)",
    )
    .bind(crate::timelapse::compress_gzip_fast(&vec![0u8; 50 * 50 * 8]).unwrap())
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let r_missing = get_timelapse_frame(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(999)).await;
    assert_eq!(r_missing.status(), StatusCode::NOT_FOUND);

    let r_other = get_timelapse_frame(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(2)).await;
    assert_eq!(r_other.status(), StatusCode::NOT_FOUND);

    let r_ok = get_timelapse_frame(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(1)).await;
    assert_eq!(r_ok.status(), StatusCode::OK);
    assert_eq!(
        r_ok.headers().get(header::CONTENT_ENCODING).and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(
        r_ok.headers().get("x-board-width").and_then(|v| v.to_str().ok()),
        Some("50")
    );
    assert_eq!(
        r_ok.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );

    // content_hash 未設定（弱い旧識別子）では不一致の v は 409 (no-store)、一致しても immutable にしない
    let r_mismatch = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery {
            season_id: None,
            v: Some("abc123".to_string()),
        }),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(1),
    )
    .await;
    assert_eq!(r_mismatch.status(), StatusCode::CONFLICT);
    assert_eq!(r_mismatch.headers()["x-timelapse-version-mismatch"], "1");
    assert_eq!(
        r_mismatch.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // 一覧が返す弱い旧識別子で取得すると 200 だが immutable にはならない
    let list_resp = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_bytes = axum::body::to_bytes(list_resp.into_body(), usize::MAX).await.unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_bytes).unwrap();
    let weak_hash = list_json["frames"][0]["content_hash"].as_str().unwrap().to_string();
    let r_weak = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery {
            season_id: None,
            v: Some(weak_hash),
        }),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(1),
    )
    .await;
    assert_eq!(r_weak.status(), StatusCode::OK);
    assert_eq!(
        r_weak.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );

    // 強い内容識別子（r1:...）が一致する場合のみ immutable を返す
    let strong_hash = crate::state::compute_timelapse_content_hash(50, 50, &vec![0u8; 50 * 50 * 8]);
    sqlx::query("UPDATE timelapse_frames SET content_hash = ? WHERE id = 1")
        .bind(&strong_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    let r_versioned = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery {
            season_id: None,
            v: Some(strong_hash),
        }),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(1),
    )
    .await;
    assert_eq!(r_versioned.status(), StatusCode::OK);
    assert_eq!(
        r_versioned.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("public, max-age=3600, immutable")
    );
}

#[tokio::test]
async fn full_timelapse_frame_rejects_invalid_gzip_length_and_stale_content() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &[1; 50 * 50]);
    let state = Arc::new(AppState::new(
        test_config(), pool, board, MapGenParams::default_with_seed(62), 1,
    ));
    let addr = "127.0.0.1:12399".parse().unwrap();
    let raw = [0; 4 * 2 * 8];
    let hash = crate::state::compute_timelapse_content_hash(4, 2, &raw);
    let gzip = |bytes: &[u8]| crate::timelapse::compress_gzip_fast(bytes).unwrap();
    let valid = gzip(&raw);
    for stored in [Some(&hash), None] {
        sqlx::query("INSERT OR REPLACE INTO timelapse_frames
            (id, season_id, tick_number, board_width, board_height, snapshot_gz, content_hash, created_at)
            VALUES (1,1,0,4,2,?,?,'now')").bind(&valid).bind(stored).execute(&state.pool).await.unwrap();
        let reads = || crate::api::timelapse_api::FULL_READS.get();
        let before = reads();
        let get = |v| get_timelapse_frame(axum::extract::Query(TimelapseQuery { season_id: Some(1), v }),
            ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(1));
        let held = state.timelapse_full_frame_sem.acquire_many(8).await.unwrap();
        assert_eq!(get(Some("stale".into())).await.status(), StatusCode::CONFLICT);
        assert_eq!(get(None).await.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reads(), before);
        drop(held);
        if stored.is_some() {
            let entered = Arc::new(tokio::sync::Notify::new());
            let resume = Arc::new(tokio::sync::Notify::new());
            let start = || Box::pin(crate::api::timelapse_api::FULL_GATE.scope(
                (entered.clone(), resume.clone()), get(None)));
            let mut first = start();
            tokio::select! { _ = entered.notified() => {}, _ = &mut first => panic!("early response") }
            let mut second = start();
            tokio::select! { _ = entered.notified() => {}, _ = &mut second => panic!("not shared") }
            drop(first);
            assert_eq!(state.timelapse_full_frame_sem.available_permits(), 7);
            resume.notify_one();
            let response = second.await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap().as_ref(), valid.as_slice());
            assert_eq!(state.timelapse_full_frame_sem.available_permits(), 8);
            assert!(state.timelapse_full_verify_inflight.lock().is_empty());
        }
        assert_eq!(get(None).await.status(), StatusCode::OK);
        assert_eq!(reads(), before + if stored.is_some() { 3 } else { 1 });
    }
    for (data, expected) in [
        (valid.clone(), StatusCode::OK),
        (gzip(&[1; 64]), StatusCode::CONFLICT),
        (gzip(&[0; 63]), StatusCode::INTERNAL_SERVER_ERROR),
        (gzip(&[0; 65]), StatusCode::INTERNAL_SERVER_ERROR),
        (valid[..valid.len() - 1].to_vec(), StatusCode::INTERNAL_SERVER_ERROR),
        ([valid.clone(), gzip(&[1])].concat(), StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        sqlx::query(
            "INSERT OR REPLACE INTO timelapse_frames
             (id, season_id, tick_number, board_width, board_height, snapshot_gz, content_hash, created_at)
             VALUES (1, 1, 0, 4, 2, ?, ?, '2026-12-16T00:00:00Z')",
        )
        .bind(data)
        .bind(&hash)
        .execute(&state.pool)
        .await
        .unwrap();
        let response = get_timelapse_frame(
            axum::extract::Query(TimelapseQuery { season_id: Some(1), v: Some(hash.clone()) }),
            ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(1),
        ).await;
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(body.as_ref(), valid.as_slice());
        } else if expected == StatusCode::CONFLICT {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
}

#[tokio::test]
async fn delta_frame_content_hash_depends_on_reconstructed_board_and_rejects_stale_keyframe() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(61);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let addr: SocketAddr = "127.0.0.1:12399".parse().unwrap();

    // 異なるキーフレーム (kf_a / kf_b) に同一の変更セル差分を適用した復元盤面
    let kf_a = vec![1u8; 4 * 4 * 8];
    let mut kf_b = kf_a.clone();
    kf_b[8] = 9; // セル1が異なる

    let mut frame_a = kf_a.clone();
    frame_a[0] = 5; // セル0を同じ値5へ変更
    let mut frame_b = kf_b.clone();
    frame_b[0] = 5; // 同じ差分ペイロードになる

    let delta_a = crate::timelapse::encode_delta_if_compact_with_seq(&kf_a, &frame_a, 1).unwrap();
    let delta_b = crate::timelapse::encode_delta_if_compact_with_seq(&kf_b, &frame_b, 1).unwrap();
    assert_eq!(delta_a, delta_b, "前提: 差分バイト列自体は同一");

    let hash_a = crate::state::compute_timelapse_content_hash(4, 4, &frame_a);
    let hash_b = crate::state::compute_timelapse_content_hash(4, 4, &frame_b);
    assert_ne!(hash_a, hash_b, "復元盤面が異なれば差分フレームの識別子も異なる");

    let kf_a_gz = crate::timelapse::compress_gzip_fast(&kf_a).unwrap();
    let kf_b_gz = crate::timelapse::compress_gzip_fast(&kf_b).unwrap();
    let delta_gz = crate::timelapse::compress_gzip_fast(&delta_a).unwrap();
    let kf_a_hash = crate::state::compute_timelapse_content_hash(4, 4, &kf_a);

    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, content_hash, created_at)
         VALUES (1, 10, 0, 4, 4, ?, 0, NULL, ?, '2026-12-16T00:00:00Z')",
    )
    .bind(&kf_a_gz)
    .bind(&kf_a_hash)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, content_hash, created_at)
         VALUES (2, 10, 1, 4, 4, ?, 1, 1, ?, '2026-12-16T00:01:00Z')",
    )
    .bind(&delta_gz)
    .bind(&hash_a)
    .execute(&state.pool)
    .await
    .unwrap();

    // 正常時: strong hash 一致で 200 + immutable
    let r_ok = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery {
            season_id: Some(10),
            v: Some(hash_a.clone()),
        }),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(2),
    )
    .await;
    assert_eq!(r_ok.status(), StatusCode::OK);
    assert_eq!(
        r_ok.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("public, max-age=3600, immutable")
    );

    // キーフレームが差し替わり復元盤面が変わった場合、旧版指定は 409 (no-store) で再一覧を促す
    sqlx::query("UPDATE timelapse_frames SET snapshot_gz = ? WHERE id = 1")
        .bind(&kf_b_gz)
        .execute(&state.pool)
        .await
        .unwrap();
    let r_stale = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery {
            season_id: Some(10),
            v: Some(hash_a),
        }),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(2),
    )
    .await;
    assert_eq!(r_stale.status(), StatusCode::CONFLICT);
    assert_eq!(r_stale.headers()["x-timelapse-version-mismatch"], "1");
    assert_eq!(
        r_stale.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn list_timelapse_frames_returns_all_frames_beyond_500_in_ascending_order() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(60);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let addr: SocketAddr = "127.0.0.1:12352".parse().unwrap();

    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let refresh = state.timelapse_frames_refresh_lock.lock().await;
    for id in [0, -1] {
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            list_timelapse_frames(
                axum::extract::Query(TimelapseQuery { season_id: Some(id), ..Default::default() }),
                ConnectInfo(addr), State(state.clone()), HeaderMap::new(),
            ),
        ).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    drop(refresh);
    for tick in 0..520i64 {
        sqlx::query(
            "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (10, ?, 50, 50, X'1f8b', 0, NULL, ?)",
        )
        .bind(tick)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let resp = list_timelapse_frames(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let frames = json["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 520);
    assert_eq!(frames[0]["tick_number"], 0);
    assert_eq!(frames[519]["tick_number"], 519);
}

#[tokio::test]
async fn get_timelapse_frame_reconstructs_delta_chain_into_full_gzip_snapshot() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(61);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let addr: SocketAddr = "127.0.0.1:12353".parse().unwrap();

    // tick 0 (KF) -> tick 1 (Delta) -> tick 2 (Delta) を通常経路で保存
    state.capture_timelapse_frame(0).await.unwrap();
    let expected_raw1 = {
        let mut b = state.board.write();
        b.cells[5].color_id = 9;
        b.cells[5].faction_id = 3;
        b.cells[5].layers = 2;
        b.as_bytes_le().into_owned()
    };
    state.capture_timelapse_frame(1).await.unwrap();
    let expected_raw2 = {
        let mut b = state.board.write();
        b.cells[5].layers = 4;
        b.cells[2499].color_id = 15;
        b.cells[2499].faction_id = 7;
        b.cells[2499].layers = 1;
        b.as_bytes_le().into_owned()
    };
    state.capture_timelapse_frame(2).await.unwrap();

    let ids_and_enc: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, encoding FROM timelapse_frames WHERE season_id = 10 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(ids_and_enc.len(), 3);
    assert_eq!(ids_and_enc[0].1, crate::timelapse::TIMELAPSE_ENCODING_FULL);
    assert_eq!(ids_and_enc[1].1, crate::timelapse::TIMELAPSE_ENCODING_DELTA);
    assert_eq!(ids_and_enc[2].1, crate::timelapse::TIMELAPSE_ENCODING_DELTA);

    let slots = state.timelapse_frame_sem.acquire_many(
        state.timelapse_frame_sem.available_permits() as u32,
    ).await.unwrap();
    for (index, status) in [(0, StatusCode::OK), (1, StatusCode::SERVICE_UNAVAILABLE)] {
        let resp = get_timelapse_frame(
            axum::extract::Query(TimelapseQuery::default()),
            ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(ids_and_enc[index].0),
        ).await;
        assert_eq!(resp.status(), status);
    }
    assert_eq!(state.delta_chain_reads.load(std::sync::atomic::Ordering::Relaxed), 0);
    drop(slots);

    let joined = Arc::new(tokio::sync::Semaphore::new(0));
    let resume = Arc::new(tokio::sync::Notify::new());
    *state.delta_gate.lock() = Some((ids_and_enc[1].0, joined.clone(), resume.clone()));
    let get = |id| {
        let state = state.clone();
        tokio::spawn(async move {
            get_timelapse_frame(axum::extract::Query(TimelapseQuery::default()),
                ConnectInfo(addr), State(state), HeaderMap::new(), Path(id)).await
        })
    };
    let seven = state.timelapse_frame_sem.acquire_many(7).await.unwrap();
    let preparing = Arc::new(tokio::sync::Semaphore::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    *state.prepare_gate.lock() = Some((preparing.clone(), release.clone()));
    let first = get(ids_and_enc[1].0);
    preparing.acquire().await.unwrap().forget();
    let second = get(ids_and_enc[1].0);
    preparing.acquire().await.unwrap().forget();
    assert!(state.delta_flights.lock().is_empty());
    assert_eq!(get(ids_and_enc[2].0).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.delta_chain_reads.load(std::sync::atomic::Ordering::Relaxed), 2);
    release.notify_one();
    joined.acquire_many(2).await.unwrap().forget();
    assert_eq!(state.delta_flights.lock().len(), 1);
    assert!(state.delta_preparing.lock().is_empty());
    resume.notify_one();
    for task in [first, second] { assert_eq!(task.await.unwrap().status(), StatusCode::OK); }
    *state.prepare_gate.lock() = None;
    drop(seven);
    let requests: Vec<_> = (0..8).map(|_| get(ids_and_enc[1].0)).collect();
    tokio::time::timeout(std::time::Duration::from_secs(10), joined.acquire_many(8))
        .await.unwrap().unwrap().forget();
    assert_eq!(state.timelapse_frame_sem.available_permits(), 7);
    assert_eq!(state.delta_flights.lock().len(), 1);
    let held = state.timelapse_frame_sem.acquire_many(7).await.unwrap();
    let reads = || state.delta_chain_reads.load(std::sync::atomic::Ordering::Relaxed);
    let before = reads();
    assert_eq!(get(ids_and_enc[2].0).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reads(), before);
    let cancelled = get(ids_and_enc[1].0);
    joined.acquire().await.unwrap().forget();
    assert_eq!(reads(), before + 1);
    cancelled.abort();
    let _ = cancelled.await;
    // 表示版もIDも同じまま圧縮列だけを差し替えた場合は合流できない。
    let id = ids_and_enc[1].0;
    let original: Vec<u8> = sqlx::query_scalar("SELECT snapshot_gz FROM timelapse_frames WHERE id=?")
        .bind(id).fetch_one(&state.pool).await.unwrap();
    sqlx::query("UPDATE timelapse_frames SET snapshot_gz=x'001122' WHERE id=?")
        .bind(id).execute(&state.pool).await.unwrap();
    assert_eq!(get(id).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("UPDATE timelapse_frames SET snapshot_gz=? WHERE id=?")
        .bind(original).bind(id).execute(&state.pool).await.unwrap();
    drop(held);
    assert_eq!(get(ids_and_enc[2].0).await.unwrap().status(), StatusCode::OK);
    resume.notify_one();
    for request in requests {
        let response = request.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let gz = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(crate::timelapse::decompress_gzip_bounded(&gz, expected_raw1.len()).unwrap(), expected_raw1);
    }
    *state.delta_gate.lock() = None;
    assert!(state.delta_flights.lock().is_empty());
    let id = ids_and_enc[1].0;
    let saved: Vec<u8> = sqlx::query_scalar("SELECT snapshot_gz FROM timelapse_frames WHERE id=?")
        .bind(id).fetch_one(&state.pool).await.unwrap();
    sqlx::query("UPDATE timelapse_frames SET snapshot_gz=x'001122' WHERE id=?")
        .bind(id).execute(&state.pool).await.unwrap();
    assert_eq!(get(id).await.unwrap().status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(state.delta_flights.lock().is_empty());
    sqlx::query("UPDATE timelapse_frames SET snapshot_gz=? WHERE id=?")
        .bind(saved).bind(id).execute(&state.pool).await.unwrap();

    // tick 1 と tick 2 を API 経由で取得し、gzip 展開結果が元盤面と完全一致することを確認
    for (frame_id, expected_raw) in [
        (ids_and_enc[1].0, expected_raw1),
        (ids_and_enc[2].0, expected_raw2),
    ] {
        let resp = get_timelapse_frame(
            axum::extract::Query(TimelapseQuery::default()),
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            Path(frame_id),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok()),
            Some("gzip")
        );
        let gz_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let raw = crate::timelapse::decompress_gzip_bounded(
            &gz_bytes,
            expected_raw.len(),
        )
        .unwrap();
        assert_eq!(raw, expected_raw);
    }

    // 異なる8フレームをそれぞれ復元直前で保持する。
    for tick in 3..=9 {
        state.board.write().cells[5].layers = tick as u8;
        state.capture_timelapse_frame(tick).await.unwrap();
    }
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM timelapse_frames WHERE season_id=10 AND encoding=? ORDER BY id",
    ).bind(crate::timelapse::TIMELAPSE_ENCODING_DELTA).fetch_all(&state.pool).await.unwrap();
    assert_eq!(ids.len(), 9);
    let mut active = Vec::new();
    for &id in &ids[..8] {
        let ready = Arc::new(tokio::sync::Semaphore::new(0));
        let release = Arc::new(tokio::sync::Notify::new());
        *state.delta_gate.lock() = Some((id, ready.clone(), release.clone()));
        let request = get(id);
        tokio::time::timeout(std::time::Duration::from_secs(5), ready.acquire())
            .await.unwrap().unwrap().forget();
        active.push((request, release));
    }
    assert_eq!(state.timelapse_frame_sem.available_permits(), 0);
    let before = reads();
    assert_eq!(get(ids[8]).await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reads(), before);
    *state.delta_gate.lock() = None;
    for (request, release) in active {
        release.notify_one();
        assert_eq!(request.await.unwrap().status(), StatusCode::OK);
    }
    assert_eq!(get(ids[8]).await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn large_diplomacy_history_rejects_only_bundle() {
    let state = Arc::new(AppState::new(test_config(),init_memory_db().await.unwrap(),
        Board::from_terrain(50,50,&vec![1;2500]),MapGenParams::default_with_seed(1),10));
    let addr:SocketAddr = "127.0.0.1:12363".parse().unwrap();
    sqlx::query("INSERT INTO timelapse_frames (season_id,tick_number,board_width,board_height,snapshot_gz,created_at) VALUES (10,1,50,50,X'1f8b0800','2026')")
        .execute(&state.pool).await.unwrap();
    // 1フレーム・1000イベントに旧同盟24行を加えて初めて64 MiBを超える。
    let json = serde_json::to_string(&"a".repeat(65536)).unwrap();
    sqlx::query("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<1000)
        INSERT INTO timelapse_events(season_id,tick_number,kind,payload_json,created_at)
        SELECT 10,i,'large',?,'2026' FROM t").bind(&json).execute(&state.pool).await.unwrap();
    let legacy = format!(r#"[{{"id":1,"name":{json},"color_id":2,"members":[]}}]"#);
    sqlx::query("WITH RECURSIVE t(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM t WHERE i<24)
        INSERT INTO timelapse_alliances SELECT 10,i,? FROM t")
        .bind(legacy).execute(&state.pool).await.unwrap();
    let query = || axum::extract::Query(TimelapseQuery::default());
    let bundle = export_timelapse_bundle(query(),ConnectInfo(addr),State(state.clone()),HeaderMap::new()).await;
    assert_eq!(bundle.status(),StatusCode::PAYLOAD_TOO_LARGE);
    let list = list_timelapse_frames(query(),ConnectInfo(addr),State(state),HeaderMap::new()).await;
    assert_eq!(list.status(),StatusCode::OK);
    assert!(axum::body::to_bytes(list.into_body(),usize::MAX).await.unwrap().len() > 64*1024*1024);
}

#[tokio::test]
async fn export_timelapse_bundle_returns_404_when_empty() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(11);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let addr: SocketAddr = "127.0.0.1:12360".parse().unwrap();

    let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn export_timelapse_bundle_streams_valid_tlb1_without_recompression_and_enforces_rate_limit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(12);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let client_ip = SocketAddr::from(([127, 0, 0, 1], 12361));

    // 生存勢力と滅亡勢力履歴を登録
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 10, '生存勢力', 5, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_history (season_id, faction_id, name, color_id) VALUES (10, 2, '滅亡勢力', 12)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let raw = [0; 4 * 2 * 8];
    let gz0 = crate::timelapse::compress_gzip_fast(&raw).unwrap();
    let hash = crate::state::compute_timelapse_content_hash(4, 2, &raw);
    assert_eq!(hash, "r1:09bcb0c5a753f4f6788d075d4810bd10");
    let gz1 = crate::timelapse::compress_gzip_fast(b"TLD1\0\0\0\0").unwrap();
    let gz_other = b"\x1f\x8b\x08\x00other-season".to_vec();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at, content_hash)
         VALUES (1, 10, 0, 4, 2, ?, 0, NULL, ?, ?), (2, 10, 1, 4, 2, ?, 1, 1, ?, NULL), (3, 9, 0, 50, 50, ?, 0, NULL, ?, NULL)",
    )
    .bind(&gz0)
    .bind(&now)
    .bind(&hash)
    .bind(&gz1)
    .bind(&now)
    .bind(&gz_other)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut app = crate::runtime::router::build_app_router(state.clone());

    let call_bundle = |app: &mut axum::Router| {
        let mut req = axum::http::Request::builder()
            .method(axum::http::Method::GET)
            .uri("/api/timelapse/bundle")
            .header(header::ACCEPT_ENCODING, "gzip")
            .body(axum::body::Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(client_ip));
        let svc = app.clone();
        async move {
            let mut svc = svc;
            futures_util::future::poll_fn(|cx| {
                <axum::Router as tower::Service<axum::http::Request<axum::body::Body>>>::poll_ready(
                    &mut svc, cx,
                )
            })
            .await
            .unwrap();
            <axum::Router as tower::Service<axum::http::Request<axum::body::Body>>>::call(
                &mut svc, req,
            )
            .await
            .unwrap()
        }
    };

    // 1回目: ルーターの CompressionLayer 経由でも二重圧縮されず Content-Length が保持されること
    let resp = call_bundle(&mut app).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers().get(header::CONTENT_ENCODING).is_none(),
        "TLB1 バンドルは二重圧縮されるべきではありません"
    );
    let declared_len: usize = resp
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse().ok())
        .expect("Content-Length ヘッダが付与されるべきです");

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body.len(), declared_len);
    assert_eq!(&body[0..4], b"TLB1");

    let header_len = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
    let header_json: serde_json::Value =
        serde_json::from_slice(&body[8..8 + header_len]).unwrap();
    assert_eq!(header_json["version"], 2);
    assert_eq!(header_json["season_id"], 10);
    assert_eq!(header_json["max_layers"], 100);
    assert_eq!(header_json["assimilation_required_ticks"], 10);

    let factions = header_json["factions"].as_array().unwrap();
    assert_eq!(factions.len(), 2);
    assert!(factions.iter().any(|f| f["id"] == 1 && f["name"] == "生存勢力"));
    assert!(factions.iter().any(|f| f["id"] == 2 && f["name"] == "滅亡勢力"));

    let frames = header_json["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["id"], 1);
    assert_eq!(frames[0]["gz_len"], gz0.len());
    assert_eq!(frames[0]["encoding"], 0);
    assert_eq!(frames[0]["content_hash"], hash);
    assert!(frames[1].get("content_hash").is_none());
    assert!(frames[0].get("keyframe_id").is_none());
    assert_eq!(frames[1]["id"], 2);
    assert_eq!(frames[1]["gz_len"], gz1.len());
    assert_eq!(frames[1]["encoding"], 1);
    assert_eq!(frames[1]["keyframe_id"], 1);

    let offset0 = 8 + header_len;
    let offset1 = offset0 + gz0.len();
    assert_eq!(&body[offset0..offset1], gz0.as_slice());
    assert_eq!(&body[offset1..], gz1.as_slice());

    // バースト上限 (3回) を超える 4 回目は 429 となること
    assert_eq!(call_bundle(&mut app).await.status(), StatusCode::OK);
    assert_eq!(call_bundle(&mut app).await.status(), StatusCode::OK);
    assert_eq!(call_bundle(&mut app).await.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn export_timelapse_bundle_streams_all_frames_beyond_500() {
    let dir = std::env::temp_dir().join(format!("seiryokuzu_export_{}", rand::random::<u64>()));
    std::fs::create_dir(&dir).unwrap();
    let pool = crate::db::init_db(&dir.join("game.db")).await.unwrap();
    let params = MapGenParams::default_with_seed(14);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let addr: SocketAddr = "127.0.0.1:12363".parse().unwrap();

    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    for tick in 0..520i64 {
        let (enc, kf_id): (i64, Option<i64>) = if tick % 64 == 0 {
            (0, None)
        } else {
            (1, Some((tick / 64) * 64 + 1))
        };
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (?, 10, ?, 50, 50, X'1f8b0800', ?, ?, ?)",
        )
        .bind(tick + 1)
        .bind(tick)
        .bind(enc)
        .bind(kf_id)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let header_len = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
    let header_json: serde_json::Value =
        serde_json::from_slice(&body[8..8 + header_len]).unwrap();
    assert_eq!(header_json["version"], 2);
    let frames = header_json["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 520);
    assert_eq!(frames[0]["tick_number"], 0);
    assert_eq!(frames[0]["encoding"], 0);
    assert_eq!(frames[1]["encoding"], 1);
    assert_eq!(frames[1]["keyframe_id"], 1);
    assert_eq!(frames[519]["tick_number"], 519);
    assert_eq!(body.len(), 8 + header_len + 520 * 4);

    // 送信キューが満杯で後続バッチが未読の間に削除された場合は破損データを返さない。
    let resp = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo("127.0.0.2:12363".parse().unwrap()),
        State(state.clone()),
        HeaderMap::new(),
    ).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let deleted = sqlx::query("DELETE FROM timelapse_frames WHERE season_id = 10 AND id BETWEEN 65 AND 128")
        .execute(&state.pool).await.unwrap();
    assert_eq!(deleted.rows_affected(), 64);
    let err = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap_err();
    assert!(err.to_string().contains("送信途中で削除"));
    state.pool.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn export_timelapse_bundle_rejects_invalid_encoding_and_delta_chain() {
    let now = Utc::now().to_rfc3339();
    let addr: SocketAddr = "127.0.0.1:12364".parse().unwrap();

    let make_state = || async {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(15);
        let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        Arc::new(AppState::new(test_config(), pool, board, params, 10))
    };

    // (a) 先頭フレームが差分（基準キーフレーム不在）
    {
        let state = make_state().await;
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (2, 10, 1, 50, 50, X'1f8b0800', 1, 1, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    // (b) 別キーフレームを跨いだ keyframe_id 参照
    {
        let state = make_state().await;
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 10, 0, 50, 50, X'1f8b0800', 0, NULL, ?), (2, 10, 1, 50, 50, X'1f8b0800', 0, NULL, ?), (3, 10, 2, 50, 50, X'1f8b0800', 1, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    // (c) キーフレームと差分フレームの board_width 不一致
    {
        let state = make_state().await;
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 10, 0, 50, 50, X'1f8b0800', 0, NULL, ?), (2, 10, 1, 100, 100, X'1f8b0800', 1, 1, ?)",
        )
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    // 差分の上限は通常再生と同じで、次の全量フレームで数え直す。
    let limit = crate::timelapse::MAX_TIMELAPSE_DELTA_CHAIN_LEN as i64;
    for (count, expected) in [(limit, StatusCode::OK), (limit + 1, StatusCode::INTERNAL_SERVER_ERROR)] {
        let state = make_state().await;
        sqlx::query(
            "WITH RECURSIVE frames(n) AS (VALUES (0) UNION ALL SELECT n+1 FROM frames WHERE n < ?)
             INSERT INTO timelapse_frames
                (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at)
             SELECT n+1, 10, n, 4, 2, X'01', n NOT IN (0, 2),
                    CASE WHEN n=1 THEN 1 WHEN n>2 THEN 3 END, ?
             FROM frames",
        )
        .bind(count + 2)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let resp = export_timelapse_bundle(
            axum::extract::Query(TimelapseQuery::default()), ConnectInfo(addr), State(state), HeaderMap::new(),
        ).await;
        assert_eq!(resp.status(), expected);
    }

    // (d) 未対応の encoding 値
    {
        let state = make_state().await;
        sqlx::query(
            "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 10, 0, 50, 50, X'1f8b0800', 2, NULL, ?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let resp = export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(state), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}

#[tokio::test]
async fn export_timelapse_bundle_enforces_global_concurrency_limit_and_releases_permit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let gz = b"\x1f\x8b\x08\x00frame0".to_vec();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 10, 0, 50, 50, ?, ?)",
    )
    .bind(&gz)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let held_permits = Arc::clone(&state.timelapse_export_semaphore)
        .acquire_many_owned(crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS as u32)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:12362".parse().unwrap();
    let resp_busy =
        export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new())
            .await;
    assert_eq!(resp_busy.status(), StatusCode::SERVICE_UNAVAILABLE);

    drop(held_permits);

    let resp_ok =
        export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new())
            .await;
    assert_eq!(resp_ok.status(), StatusCode::OK);
    let _body = axum::body::to_bytes(resp_ok.into_body(), usize::MAX)
        .await
        .unwrap();
    // ストリームタスクの drop 完了を待ってパーミット返却を確認する
    tokio::task::yield_now().await;
    assert_eq!(
        state.timelapse_export_semaphore.available_permits(),
        crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS
    );
}

async fn large_bundle_stream() -> (Arc<AppState>, axum::body::BodyDataStream, Vec<u8>) {
    use futures_util::StreamExt;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let gz: Vec<u8> = (0..2 * 1024 * 1024 + 17).map(|i| (i % 251) as u8).collect();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 10, 0, 50, 50, ?, ?)",
    )
    .bind(&gz)
    .bind(Utc::now().to_rfc3339())
    .execute(&state.pool)
    .await
    .unwrap();
    let resp = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo("127.0.0.1:12364".parse().unwrap()),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();
    let prefix = stream.next().await.unwrap().unwrap();
    assert_eq!(&prefix[..4], b"TLB1");
    (state, stream, gz)
}

#[tokio::test]
async fn export_timelapse_bundle_releases_slot_after_idle_timeout() {
    use futures_util::StreamExt;
    use tokio::time::{advance, pause, Duration};

    let (state, mut stream, _) = large_bundle_stream().await;
    // 配信が停滞しても接続数1のプールを占有しない。
    stream.next().await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), state.pool.acquire())
        .await
        .expect("配信中に接続が返却されていません")
        .unwrap();
    pause();
    tokio::task::yield_now().await;
    let slots = &state.timelapse_export_semaphore;
    advance(Duration::from_secs(14)).await;
    tokio::task::yield_now().await;
    assert_eq!(slots.available_permits(), crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS - 1);
    advance(Duration::from_millis(1100)).await;
    tokio::task::yield_now().await;
    assert_eq!(slots.available_permits(), crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS);
}

#[tokio::test]
async fn export_timelapse_bundle_streams_large_frame_with_continuous_progress() {
    use futures_util::StreamExt;
    use tokio::time::{sleep, Duration};

    let (_state, mut stream, expected) = large_bundle_stream().await;
    let mut received = stream.next().await.unwrap().unwrap().to_vec();
    assert_eq!(received.len(), 64 * 1024);
    tokio::time::pause();
    while let Some(chunk) = stream.next().await {
        sleep(Duration::from_millis(640)).await;
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= 64 * 1024);
        received.extend_from_slice(&chunk);
    }
    assert_eq!(received.len(), expected.len());
    assert!(received == expected);
}

#[tokio::test]
async fn export_timelapse_bundle_stops_slow_reads_during_large_frame() {
    use futures_util::StreamExt;
    use tokio::time::{sleep, Duration};

    let (state, mut stream, expected) = large_bundle_stream().await;
    let mut received = stream.next().await.unwrap().unwrap().len();
    tokio::time::pause();
    // 32 KiB/s で読み続け、個別の送信はタイムアウトさせずに平均速度の下限を下回る。
    let started = tokio::time::Instant::now();
    loop {
        sleep(Duration::from_secs(2)).await;
        match stream.next().await {
            Some(Ok(chunk)) => received += chunk.len(),
            Some(Err(_)) | None => break,
        }
    }
    assert!(started.elapsed() >= Duration::from_secs(15));
    assert!(received < expected.len());
    assert_eq!(
        state.timelapse_export_semaphore.available_permits(),
        crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS
    );
}

#[tokio::test]
async fn export_timelapse_bundle_rejects_concurrent_requests_from_same_ip_without_consuming_global_slot() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));

    // 同一 IP が既に実行中であることを再現
    state
        .timelapse_export_active_ips
        .insert("198.51.100.99".to_string());
    let addr: SocketAddr = "198.51.100.99:12345".parse().unwrap();
    let resp =
        export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new())
            .await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        state.timelapse_export_semaphore.available_permits(),
        crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS,
        "IP 重複拒否時にグローバル枠を消費してはいけません"
    );
}

#[tokio::test]
async fn export_timelapse_bundle_aborts_stream_immediately_on_shutdown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(13);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 10));
    let now = Utc::now().to_rfc3339();
    let gz = b"\x1f\x8b\x08\x00frame0".to_vec();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 10, 0, 50, 50, ?, ?)",
    )
    .bind(&gz)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // すでにシャットダウン通知済みであればストリーム送信タスクは即座に終了する
    state.trigger_shutdown();
    let addr: SocketAddr = "127.0.0.1:12363".parse().unwrap();
    let resp =
        export_timelapse_bundle(axum::extract::Query(TimelapseQuery::default()),ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new())
            .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(body.is_empty(), "シャットダウン発火時はストリームが即中断されるべきです");
    tokio::task::yield_now().await;
    assert_eq!(
        state.timelapse_export_semaphore.available_permits(),
        crate::state::MAX_CONCURRENT_TIMELAPSE_EXPORTS
    );
}

#[tokio::test]
async fn frame_list_cache_skips_database_and_expires_on_save() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr = "127.0.0.1:12345".parse().unwrap();
    let list = || list_timelapse_frames(axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    assert_eq!(list().await.status(), StatusCode::OK);
    state.capture_timelapse_frame(0).await.unwrap();
    assert!(state.timelapse_frames_cache.read().is_empty());
    assert_eq!(list().await.status(), StatusCode::OK);
    state.pool.close().await;
    assert_eq!(list().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn public_archive_reads_and_exports_only_selected_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    state.game_rules.write().max_layers = 8;
    state.capture_timelapse_frame(0).await.unwrap();
    state.capture_timelapse_frame(1).await.unwrap();
    let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    crate::db::archive_timelapse_in_tx(&mut tx, 1, 7, state.current_game_rules()).await.unwrap();
    tx.commit().await.unwrap();
    state.season_id.store(2, Ordering::Release);
    state.game_rules.write().max_layers = 12;
    let list = list_timelapse_seasons(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let data: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(data["seasons"][0]["season_id"], 2);
    assert_eq!(data["seasons"][1]["season_number"], 7);
    let archived = || axum::extract::Query(TimelapseQuery { season_id: Some(1), ..Default::default() });
    // メモリDBの単一接続を保持し、過去一覧が版を記録してから現シーズンを更新する。
    let connection = state.pool.acquire().await.unwrap();
    let pending = list_timelapse_frames(archived(), ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    tokio::pin!(pending);
    tokio::select! {
        biased;
        _ = &mut pending => panic!("DB取得前に完了"),
        _ = tokio::task::yield_now() => {}
    }
    assert!(state.timelapse_frames_refresh_lock.try_lock().is_err());
    state.invalidate_timelapse_frames(Some(2));
    drop(connection);
    let frames = pending.await;
    let data: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(frames.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(data["season"]["max_layers"], 8);
    assert_eq!(data["frames"].as_array().unwrap().len(), 2);
    let frame = data["frames"][1]["id"].as_i64().unwrap();
    let before = state.recording_version(1);
    let payload = state.timelapse_frames_cache.read()[&1].1.clone();
    state.invalidate_factions_only_cache();
    state.invalidate_factions_cache();
    state.capture_timelapse_frame(2).await.unwrap();
    assert_eq!(state.recording_version(1), before);
    let again = list_timelapse_frames(archived(), ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(state.timelapse_frames_cache.read()[&1].1.as_ptr(), payload.as_ptr());
    for (sid, expected) in [(Some(1), 200), (None, 404), (Some(3), 404), (Some(0), 400)] {
        let res = get_timelapse_frame(axum::extract::Query(TimelapseQuery { season_id: sid, ..Default::default() }),
            ConnectInfo(addr), State(state.clone()), HeaderMap::new(), Path(frame)).await;
        assert_eq!(res.status().as_u16(), expected);
    }
    let res = export_timelapse_bundle(archived(), ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let header: serde_json::Value = serde_json::from_slice(&bytes[8..8+size]).unwrap();
    assert_eq!(header["season_id"], 1);
    assert_eq!(header["season_number"], 7);
    assert_eq!(header["max_layers"], 8);
    assert_eq!(header["frames"].as_array().unwrap().len(), 2);
    sqlx::query("UPDATE timelapse_archives SET retained = 0").execute(&state.pool).await.unwrap();
    state.invalidate_timelapse_frames(None);
    let res = list_timelapse_frames(archived(), ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn timelapse_api_rejects_zero_length_frames_in_both_frame_and_bundle_endpoints() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 1, 0, 50, 50, X'', 0, NULL, '2026-12-16T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let frame_res = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(1),
    )
    .await;
    assert_eq!(frame_res.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let bundle_res = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(bundle_res.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn timelapse_api_rejects_full_frame_and_bundle_when_one_side_exceeds_max_even_if_total_bytes_match() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();

    // 1 x 2049: 総バイト数は 1 * 2049 * 8 = 16392 bytes で一致するが、片辺が上限 (2048) を超過
    let raw = vec![1u8; 2049 * 8];
    let gz = crate::timelapse::compress_gzip_fast(&raw).unwrap();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 1, 0, 1, 2049, ?, 0, NULL, '2026-12-16T00:00:00Z')",
    )
    .bind(&gz)
    .execute(&state.pool)
    .await
    .unwrap();

    let frame_res = get_timelapse_frame(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(1),
    )
    .await;
    assert_eq!(frame_res.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let bundle_res = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(bundle_res.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn regenerate_map_clears_alliance_history_for_current_season_only() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(5);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 2));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 別シーズン (season_id=1) の保存済みアーカイブと同盟履歴を用意
    sqlx::query(
        "INSERT INTO timelapse_archives (season_id, season_number, start_unix, end_unix, max_layers, assimilation_required_ticks, retained)
         VALUES (1, 1, 100, 200, 10, 10, 1)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timelapse_alliances (season_id, frame_id, alliances_json)
         VALUES (1, 1, '[{\"id\":99,\"name\":\"過去盟\",\"color_id\":7,\"members\":[100,101]}]')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 現行シーズン (season_id=2) で旧同盟を作成して撮影
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES
        (10,2,'旧A',1,1,'x'),(20,2,'旧B',2,2,'x')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 2, '旧北盟', 3)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated) VALUES (2, 1, 10, 1), (2, 1, 20, 0)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.capture_timelapse_frame(1).await.unwrap();
    let before_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_alliances WHERE season_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(before_cnt, 1);

    // 同一シーズンでマップを再生成
    state
        .regenerate_map(MapGenParams::default_with_seed(6))
        .await
        .unwrap();

    // 当該シーズンの旧同盟履歴は削除され、別シーズンの保存済み履歴は保持される
    let cur_after_regen: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_alliances WHERE season_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cur_after_regen, 0);
    let other_after_regen: String =
        sqlx::query_scalar("SELECT alliances_json FROM timelapse_alliances WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert!(other_after_regen.contains("過去盟"));

    // 未加盟の新勢力を作成して再撮影（Tick 0 + 直後フレーム）
    let _u1 = insert_test_user(&state.pool, "regen_al_u1", "tok_regen_al_u1").await;
    let (fx, fy) = {
        let board = state.board.read();
        let mut found = None;
        'search: for y in 0..board.height {
            for x in 0..board.width {
                if let Some(cell) = board.cells.get(y * board.width + x) {
                    if cell.is_land() && cell.faction_id == 0 {
                        found = Some((x as i64, y as i64));
                        break 'search;
                    }
                }
            }
        }
        found.expect("再生成後の盤面に空き陸マスがあること")
    };
    let create_res = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_regen_al_u1"),
        Json(CreateFactionPayload {
            name: "新勢力".into(),
            color_id: 2,
            x: Some(fx),
            y: Some(fy),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);
    state.capture_timelapse_frame(1).await.unwrap();

    // 一覧 API に旧同盟が出ないこと
    let list_res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(list_res.status(), StatusCode::OK);
    let list_bytes = axum::body::to_bytes(list_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_bytes).unwrap();
    assert!(list_json.get("alliance_history").is_none());

    // バンドルヘッダにも旧同盟が出ないこと
    let bundle_res = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(bundle_res.status(), StatusCode::OK);
    let bundle_bytes = axum::body::to_bytes(bundle_res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bundle_bytes[0..4], b"TLB1");
    let header_len = u32::from_le_bytes(bundle_bytes[4..8].try_into().unwrap()) as usize;
    let header_json: serde_json::Value =
        serde_json::from_slice(&bundle_bytes[8..8 + header_len]).unwrap();
    assert!(header_json.get("alliance_history").is_none());
}

#[tokio::test]
async fn timelapse_frames_and_bundle_include_diplomacy_snapshots_and_events_and_omit_for_legacy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();

    // 1. 旧録画相当（last_event_id = NULL, 外交スナップショット・出来事なし）ではフィールド省略
    let raw = state.board.read().as_bytes_le().into_owned();
    let gz = crate::timelapse::compress_gzip_fast(&raw).unwrap();
    sqlx::query(
        "INSERT INTO timelapse_frames (id, season_id, tick_number, board_width, board_height, snapshot_gz, encoding, created_at)
         VALUES (1, 1, 0, 50, 50, ?, 0, '2026-01-01T00:00:00Z')",
    )
    .bind(&gz)
    .execute(&state.pool)
    .await
    .unwrap();

    let legacy_res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(legacy_res.status(), StatusCode::OK);
    let legacy_body = axum::body::to_bytes(legacy_res.into_body(), usize::MAX).await.unwrap();
    let legacy_json: serde_json::Value = serde_json::from_slice(&legacy_body).unwrap();
    assert!(legacy_json.get("diplomacy_snapshots").is_none());
    assert!(legacy_json.get("events").is_none());
    assert!(legacy_json["frames"][0].get("last_event_id").is_none());

    // 2. マップ再生成後は旧データもクリアされ、開戦＋撮影で API・TLB1 バンドル両方に含まれる
    state.regenerate_map(MapGenParams::default_with_seed(2)).await.unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, 'Red', 1, 1, '2026'), (2, 1, 'Blue', 2, 2, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let _ = crate::db::wars::declare(&mut *tx, 1, 1, 2, "2026-01-01T00:01:00Z")
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    state.capture_timelapse_frame(1).await.unwrap();

    let res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let snaps = json["diplomacy_snapshots"].as_array().unwrap();
    let events = json["events"].as_array().unwrap();
    assert!(!snaps.is_empty());
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "war_declared");
    assert!(json["frames"].as_array().unwrap().last().unwrap()["last_event_id"].as_i64().unwrap() >= 1);

    // TLB1 バンドルの JSON ヘッダにも含まれること
    let bundle_res = export_timelapse_bundle(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(bundle_res.status(), StatusCode::OK);
    let bundle_bytes = axum::body::to_bytes(bundle_res.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&bundle_bytes[0..4], b"TLB1");
    let header_len = u32::from_le_bytes([
        bundle_bytes[4],
        bundle_bytes[5],
        bundle_bytes[6],
        bundle_bytes[7],
    ]) as usize;
    let header_json: serde_json::Value =
        serde_json::from_slice(&bundle_bytes[8..8 + header_len]).unwrap();
    assert_eq!(header_json["events"].as_array().unwrap().len(), 1);
    assert!(!header_json["diplomacy_snapshots"].as_array().unwrap().is_empty());

    // マップ再生成で外交スナップショットと出来事も消えること
    state.regenerate_map(MapGenParams::default_with_seed(3)).await.unwrap();
    let ev_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_events WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ev_cnt, 0);
}

#[tokio::test]
async fn timelapse_events_record_faction_created_seceded_and_dissolved() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 3;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 0;
    }

    let leader = insert_test_user(&state.pool, "tl_ev_leader", "tok_tl_ev_l").await;
    let rebel = insert_test_user(&state.pool, "tl_ev_rebel", "tok_tl_ev_r").await;
    let addr: SocketAddr = "127.0.0.1:12348".parse().unwrap();

    // 1. 建国
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tl_ev_l"),
            Json(CreateFactionPayload {
                name: "建国テスト国".into(),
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
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 2. 加入・独立用の自塗りマス準備
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tl_ev_r"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    {
        let mut b = state.board.write();
        let idx_c = b.idx(11, 10);
        b.cells[idx_c].faction_id = orig_fid as u16;
        b.cells[idx_c].color_id = 3;
        b.cells[idx_c].layers = 4;
        b.cells[idx_c].set_core(true);
        b.set_painter_in_place(11, 10, rebel as u32);
        b.mark_chunk_dirty(11, 10);
        for x in 12usize..=16 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 3;
            b.cells[idx].layers = 3;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 7, core_count = 2 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let preview_res = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tl_ev_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(preview_res.status(), StatusCode::OK);
    let preview_body = axum::body::to_bytes(preview_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let preview_json: serde_json::Value = serde_json::from_slice(&preview_body).unwrap();
    let token = preview_json["confirmation_token"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. 独立（独立イベント＋自動開戦イベントが記録される）
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tl_ev_r"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "独立新国".into(),
                color_id: 8,
                expected_ap_cost: Some(0),
                confirmation_token: Some(token),
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let new_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(rebel)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 4. 独立新国を解散（war_ended → faction_dissolved の順に記録される）
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tl_ev_r"),
            Path(new_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    state.capture_timelapse_frame(1).await.unwrap();
    let res = list_timelapse_frames(
        axum::extract::Query(TimelapseQuery::default()),
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let events = json["events"].as_array().unwrap();
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "faction_created",
            "faction_seceded",
            "war_declared",
            "war_ended",
            "faction_dissolved",
        ]
    );
    assert_eq!(events[0]["payload"]["name"], "建国テスト国");
    assert_eq!(events[1]["payload"]["name"], "独立新国");
    assert_eq!(events[1]["payload"]["origin_faction_id"], orig_fid);
    assert!(events[1]["payload"]["seceded_cells"].as_i64().unwrap() > 0);
    assert_eq!(events[4]["payload"]["name"], "独立新国");
    assert_eq!(events[4]["payload"]["reason"], "leader");
}

#[tokio::test]
async fn legacy_alliance_parse_after_snapshot() {
    use crate::db::timelapse_diplomacy::ALLIANCE_PARSE;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let state = Arc::new(AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(1000, 500, &vec![1; 500000]), MapGenParams::default_with_seed(1), 10));
    let addr: SocketAddr = "127.0.0.1:12363".parse().unwrap();
    sqlx::query("INSERT INTO timelapse_frames (season_id,tick_number,board_width,board_height,snapshot_gz,created_at)
        VALUES (10,1,1000,500,X'1f8b0800','2026')")
        .execute(&state.pool).await.unwrap();
    let alliances = serde_json::json!([{"id":1,"name":"旧同盟","color_id":2,"members":(1..=30).collect::<Vec<_>>()}]);
    // 1フレーム。空白も含めた生バイト数だけで閾値を超える。
    sqlx::query("INSERT INTO timelapse_alliances VALUES (10,3,'broken'),(10,1,?),(10,2,'[]'),(11,4,'[]')")
        .bind(format!("{}{}", alliances, " ".repeat(256 * 1024)))
        .execute(&state.pool).await.unwrap();

    sqlx::query("WITH RECURSIVE t(i) AS (VALUES(4) UNION ALL SELECT i+1 FROM t WHERE i<1024)
        INSERT INTO timelapse_alliances SELECT 10,i,? FROM t")
        .bind(alliances.to_string()).execute(&state.pool).await.unwrap();

    for bundle in [false, true] {
        let runtime = std::thread::current().id();
        let inline = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let ready = Arc::new(tokio::sync::Notify::new());
        let (resume, wait) = std::sync::mpsc::channel();
        let wait = std::sync::Mutex::new(wait);
        let probe = {
            let (inline, total, ready) = (inline.clone(), total.clone(), ready.clone());
            Arc::new(move || {
                let first = total.fetch_add(1, Ordering::Relaxed) == 0;
                if std::thread::current().id() == runtime {
                    inline.fetch_add(1, Ordering::Relaxed);
                    ready.notify_one();
                } else if first {
                    ready.notify_one();
                    wait.lock().unwrap().recv_timeout(Duration::from_secs(30)).unwrap();
                }
            })
        };
        let app = state.clone();
        let request = tokio::spawn(ALLIANCE_PARSE.scope(probe, async move {
            let query = axum::extract::Query(TimelapseQuery::default());
            if bundle {
                export_timelapse_bundle(query, ConnectInfo(addr), State(app), HeaderMap::new()).await
            } else {
                list_timelapse_frames(query, ConnectInfo(addr), State(app), HeaderMap::new()).await
            }
        }));
        tokio::time::timeout(Duration::from_secs(20), ready.notified()).await.unwrap();
        // 単一接続のDBで、解析を止めたまま通常の読み取りが進むこと。
        let normal = tokio::time::timeout(Duration::from_secs(5),
            list_timelapse_seasons(ConnectInfo(addr), State(state.clone()), HeaderMap::new())).await.unwrap();
        assert_eq!(normal.status(), StatusCode::OK);
        let _ = resume.send(());
        let response = request.await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = if bundle {
            assert_eq!(&bytes[..4], b"TLB1");
            let len = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
            &bytes[8..8 + len]
        } else {
            &bytes[..]
        };
        let value: serde_json::Value = serde_json::from_slice(json).unwrap();
        let rows = value["alliance_history"].as_array().unwrap();
        assert_eq!(rows.len(), 1024);
        assert_eq!(&rows[..3], &serde_json::json!([
            {"from_frame_id":1,"alliances":alliances},
            {"from_frame_id":2,"alliances":[]},
            {"from_frame_id":3,"alliances":[]}
        ]).as_array().unwrap()[..]);
        assert_eq!(rows[1023]["from_frame_id"], 1024);
        assert_eq!(total.load(Ordering::Relaxed), 1024);
        assert_eq!(inline.load(Ordering::Relaxed), 0, "bundle={bundle}");
    }
}

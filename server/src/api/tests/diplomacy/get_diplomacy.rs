use super::*;

#[tokio::test]
async fn get_diplomacy_resolves_attacker_defender_and_handles_unknown_or_invalid() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let base = Utc::now();
    let ts1 = (base - chrono::Duration::seconds(10)).to_rfc3339();
    let ts2 = (base - chrono::Duration::seconds(20)).to_rfc3339();
    let ts3 = (base - chrono::Duration::seconds(30)).to_rfc3339();
    let ts4 = (base - chrono::Duration::seconds(40)).to_rfc3339();

    // 1. attacker = faction_a (10)
    // 2. attacker = faction_b (21)
    // 3. attacker = NULL（判定不能）
    // 4. attacker = 999（不整合値 -> NULL フォールバック）
    for (fa, fb, att, a_cap, b_cap, ts) in [
        (10i64, 11i64, Some(10i64), 12i64, 3i64, ts1),
        (20, 21, Some(21), 4, 9, ts2),
        (30, 31, None, 7, 2, ts3),
        (40, 41, Some(999), 0, 0, ts4),
    ] {
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, started_at) VALUES (1, ?, ?, ?, ?, ?, ?)",
        )
        .bind(fa)
        .bind(fb)
        .bind(att)
        .bind(a_cap)
        .bind(b_cap)
        .bind(&ts)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let wars = json["wars"].as_array().unwrap();
    assert_eq!(wars.len(), 4);

    assert_eq!(wars[0]["faction_a"], 10);
    assert_eq!(wars[0]["faction_b"], 11);
    assert_eq!(wars[0]["attacker_faction_id"], 10);
    assert_eq!(wars[0]["defender_faction_id"], 11);
    assert_eq!(wars[0]["faction_a_captures"], 12);
    assert_eq!(wars[0]["faction_b_captures"], 3);

    assert_eq!(wars[1]["faction_a"], 20);
    assert_eq!(wars[1]["faction_b"], 21);
    assert_eq!(wars[1]["attacker_faction_id"], 21);
    assert_eq!(wars[1]["defender_faction_id"], 20);
    assert_eq!(wars[1]["faction_a_captures"], 4);
    assert_eq!(wars[1]["faction_b_captures"], 9);

    assert_eq!(wars[2]["faction_a"], 30);
    assert_eq!(wars[2]["faction_b"], 31);
    assert!(wars[2]["attacker_faction_id"].is_null());
    assert!(wars[2]["defender_faction_id"].is_null());
    assert_eq!(wars[2]["faction_a_captures"], 7);
    assert_eq!(wars[2]["faction_b_captures"], 2);

    assert_eq!(wars[3]["faction_a"], 40);
    assert_eq!(wars[3]["faction_b"], 41);
    assert!(wars[3]["attacker_faction_id"].is_null());
    assert!(wars[3]["defender_faction_id"].is_null());
    assert_eq!(wars[3]["faction_a_captures"], 0);
    assert_eq!(wars[3]["faction_b_captures"], 0);
}

#[tokio::test]
async fn get_diplomacy_caches_public_data_and_invalidates_on_ceasefire_mutation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(3);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let season_id = state.current_season_id();

    for (uid, uname, tok, fid, fname, cid) in [
        (1i64, "dip_a", "tok_dip_a", 1i64, "外交A", 1i64),
        (2i64, "dip_b", "tok_dip_b", 2i64, "外交B", 2i64),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, unixepoch('2099-01-01T00:00:00Z'), ?)",
        )
        .bind(hash_session_token(tok))
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(fid)
        .bind(season_id)
        .bind(fname)
        .bind(cid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (?, 1, 2, 1, ?)",
    )
    .bind(season_id)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();
    let resp1 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp1.status(), StatusCode::OK);
    assert!(state.diplomacy_cache.read().is_some(), "初回取得後は外交公開キャッシュが保持されるべき");
    let cached_at_1 = state.diplomacy_cache.read().as_ref().unwrap().cached_at;

    let resp2 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let cached_at_2 = state.diplomacy_cache.read().as_ref().unwrap().cached_at;
    assert_eq!(cached_at_1, cached_at_2, "TTL 内の再取得はキャッシュを再利用するべき");

    let prop_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dip_a"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
            expected_war: Some((None, now.clone())),
            target_faction_id: 2,
            terms: Vec::new(),
            terms_display_version: None, counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    assert!(
        state.diplomacy_cache.read().is_none(),
        "停戦提案コミット後は外交公開キャッシュが無効化されるべき"
    );
    let resp3 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp3.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body3["ceasefire_proposals"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn get_diplomacy_reads_consistent_snapshot_across_wars_and_truces() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_diplomacy_snap_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let db_path = temp_dir.join("test.db");
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'a', 'h', 10, 1, ?), (2, 'b', 'h', 10, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?), (2, 1, 'F2', 2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 並行で (戦争 <-> 停戦) を単一TXで切替えながら get_diplomacy を繰り返し呼び出し、
    // 戦争と停戦が同時出現/同時欠落しない（同一読み取りTXから返る）ことを検証する
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_w = Arc::clone(&stop);
    let pool_w = state.pool.clone();
    let writer = tokio::spawn(async move {
        let mut is_war = true;
        while !stop_w.load(Ordering::Acquire) {
            let mut tx = crate::db::begin_immediate(&pool_w).await.unwrap();
            if is_war {
                sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 10, ?)",
                )
                .bind(Utc::now().to_rfc3339())
                .execute(&mut *tx)
                .await
                .unwrap();
            } else {
                sqlx::query("DELETE FROM diplomacy_truces WHERE season_id = 1")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
                )
                .bind(Utc::now().to_rfc3339())
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
            is_war = !is_war;
            tokio::task::yield_now().await;
        }
    });

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    for _ in 0..40 {
        state.invalidate_diplomacy_cache();
        let resp = get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let wars_len = json["wars"].as_array().unwrap().len();
        let truces_len = json["truces"].as_array().unwrap().len();
        assert_eq!(
            wars_len + truces_len,
            1,
            "戦争({})と停戦({})が別時点の読み取りで混在してはいけません",
            wars_len,
            truces_len
        );
    }

    stop.store(true, Ordering::Release);
    writer.await.unwrap();
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn get_diplomacy_auth_reads_alliances_and_invites_from_same_snapshot_ignoring_stale_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u_a = insert_test_user(&state.pool, "u_dip_a", "tok_dip_a").await;
    let _u_b = insert_test_user(&state.pool, "u_dip_b", "tok_dip_b").await;
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();

    for (tok, name, cid) in [("tok_dip_a", "同盟国A", 1), ("tok_dip_b", "招待国B", 2)] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: name.into(),
                    color_id: cid,
                    x: Some(99),
                    y: Some(cid),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '同盟国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '招待国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 同盟を作成し、Bへ招待を送った時点の公開外交を共有キャッシュへ載せる
    let alliance_id: i64 = sqlx::query_scalar(
        "INSERT INTO alliances (season_id, name, color_id) VALUES (1, '北方同盟', 1) RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_invites (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 匿名リクエストで承認前の共有キャッシュをウォーム化する
    let warm = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(warm.status(), StatusCode::OK);
    assert!(state
        .read_diplomacy_cache(1, std::time::Duration::from_secs(60))
        .is_ok());

    // キャッシュ無効化前にDB上で招待が承認された状態（同盟加入済み・招待なし）を作る
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliance_invites WHERE season_id = 1 AND alliance_id = ? AND faction_id = ?")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 認証済みユーザー(B)の応答は、古い共有キャッシュ(未加入)とDB(招待なし)を混在させず、
    // 同一読み取りTXから「加入済み かつ 招待なし」を一貫して返す
    let resp_b = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_dip_b")).await;
    assert_eq!(resp_b.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_b.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["alliance_invites"].as_array().unwrap().len(), 0);
    let members = json["alliances"][0]["members"].as_array().unwrap();
    assert!(
        members.iter().any(|m| m.as_i64() == Some(fid_b)),
        "認証済み応答は同盟メンバーと本人招待を同一時点に揃えるべきです"
    );
}

#[tokio::test]
async fn get_diplomacy_preserves_503_on_session_lookup_error_with_and_without_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12348".parse().unwrap();

    // sessions テーブルを一時リネームし、TX開始は成功するがセッション照会だけDB障害になる状態を作る
    sqlx::query("ALTER TABLE sessions RENAME TO sessions_disabled_for_test")
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. キャッシュなし（コールド）でのセッション照会失敗 -> 503 を維持
    let cold_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_any")).await;
    assert_eq!(cold_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 2. 匿名リクエストで共有キャッシュをウォーム化した後、キャッシュありでのセッション照会失敗 -> 503 を維持
    let warm_resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(warm_resp.status(), StatusCode::OK);
    assert!(state
        .read_diplomacy_cache(1, std::time::Duration::from_secs(60))
        .is_ok());

    let hot_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_any")).await;
    assert_eq!(hot_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 3. TX開始自体の失敗（プールクローズ）は 500 を返す
    state.invalidate_diplomacy_cache();
    state.pool.close().await;
    let tx_err_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(tx_err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn get_diplomacy_auth_aligns_season_with_session_snapshot_across_season_rollover() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u_a = insert_test_user(&state.pool, "u_roll_a", "tok_roll_a").await;
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_roll_a"),
            Json(CreateFactionPayload {
                name: "旧シーズン国".into(),
                color_id: 1,
                x: Some(99),
                y: Some(1),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧シーズン国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let alliance_id: i64 = sqlx::query_scalar(
        "INSERT INTO alliances (season_id, name, color_id) VALUES (1, '旧同盟', 1) RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. season_lifecycle_lock.write（シーズン切替）の進行中に認証済み get_diplomacy が到着した場合、
    //    切替完了まで待機し、切替後の新シーズン(2)で旧本人情報を混ぜずに一貫した匿名応答を返す
    let write_guard = state.season_lifecycle_lock.write().await;
    let dip_fut = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_roll_a"));
    tokio::pin!(dip_fut);
    assert!(futures_util::poll!(&mut dip_fut).is_pending());

    // シーズン2へ切替（旧セッション削除＋season_id=2）
    sqlx::query("DELETE FROM sessions").execute(&state.pool).await.unwrap();
    state.season_id.store(2, std::sync::atomic::Ordering::Release);
    drop(write_guard);

    let resp = dip_fut.await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["viewer_user_id"].is_null(),
        "シーズン切替後は旧本人情報と新シーズン空一覧を混在させてはいけない"
    );
    assert_eq!(json["viewer_faction_id"], 0);
    assert_eq!(json["alliances"].as_array().unwrap().len(), 0);
}

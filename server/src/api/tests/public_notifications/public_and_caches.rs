use super::*;

#[tokio::test]
async fn list_factions_retries_unavailable_clock_without_caching_zero() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let read = || list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,protection_remaining_ticks)
        VALUES (1,1,'A',1,1,'now',20)").execute(&state.pool).await.unwrap();
    for (clock, left) in [(0,20), (100,20), (101,19)] {
        state.invalidate_factions_only_cache();
        if clock == 101 {
            sqlx::query("ALTER TABLE membership_clock RENAME TO unavailable").execute(&state.pool).await.unwrap();
            assert_eq!(read().await.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(state.factions_cache.read().is_none());
            sqlx::query("ALTER TABLE unavailable RENAME TO membership_clock").execute(&state.pool).await.unwrap();
            sqlx::query("DELETE FROM membership_clock").execute(&state.pool).await.unwrap();
            assert_eq!(read().await.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(state.factions_cache.read().is_none());
        }
        sqlx::query("INSERT OR REPLACE INTO membership_clock(id,ticks) VALUES(1,?)")
            .bind(clock).execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE factions SET protection_remaining_ticks=?").bind(left).execute(&state.pool).await.unwrap();
        let response = read().await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let rows: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(rows[0]["clock_ticks"], clock);
        assert_eq!(rows[0]["protection_remaining_ticks"], left);
    }
}

#[tokio::test]
async fn alliance_rankings_read_one_snapshot_without_economy_scans() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(1000, 500, &vec![1; 500_000]), MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    sqlx::query("INSERT INTO factions(id, season_id, name, color_id, leader_user_id, created_at, territory_count)
        VALUES (1,1,'青',1,1,'now',123), (2,1,'赤',2,2,'now',45)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(7,1,'同盟',7)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,7,1)")
        .execute(&state.pool).await.unwrap();
    for id in 1..=30 {
        sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(?,?,'h',50,1,'now')")
            .bind(id).bind(format!("p{id}")).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,?,'now')")
            .bind(id).execute(&state.pool).await.unwrap();
    }
    for _ in 0..12 {
        if let Some((_, _, at, _)) = state.factions_cache.write().as_mut() {
            *at -= std::time::Duration::from_secs(5);
        }
        assert_eq!(list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await.status(), StatusCode::OK);
    }
    assert_eq!(state.economy_reads.swap(0, Ordering::Relaxed), 12);
    for _ in 0..12 {
        let res = get_alliance_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 4096).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["alliances"][0]["members"], serde_json::json!([1]));
        assert_eq!(json["factions"][1]["territory_count"], 123);
        assert_eq!(json["factions"][1]["member_count"], 30);
        assert_eq!(json["factions"][1]["ranking_alliance_id"], 7);
    }
    assert_eq!(state.economy_reads.load(Ordering::Relaxed), 0);
}


#[tokio::test]
async fn public_refresh_waiters_rebuild_caches_for_the_new_season() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let locks = (
        state.online_users_refresh_lock.lock().await,
        state.factions_refresh_lock.lock().await,
        state.player_rankings_refresh_lock.lock().await,
        state.diplomacy_refresh_lock.lock().await,
    );
    let online = list_online_users(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    let factions = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    let rankings = get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    let diplomacy = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    tokio::pin!(online, factions, rankings, diplomacy);
    assert!(futures_util::poll!(&mut online).is_pending());
    assert!(futures_util::poll!(&mut factions).is_pending());
    assert!(futures_util::poll!(&mut rankings).is_pending());
    assert!(futures_util::poll!(&mut diplomacy).is_pending());
    state.season_id.store(2, std::sync::atomic::Ordering::Release);
    drop(locks);
    let factions = factions.await;
    let map = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let cached = list_factions(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let snapshot = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    let rankings = rankings.await;
    let cached_rankings = get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    for response in [&factions, &cached, &snapshot, &rankings, &cached_rankings] {
        assert_eq!(response.headers()["x-board-generation"], format!("2:{map}"));
    }
    for response in [online.await, factions, rankings, diplomacy.await] {
        assert_eq!(response.status(), StatusCode::OK);
    }
    let ttl = std::time::Duration::from_secs(60);
    assert!(state.read_online_users_cache(2, ttl).is_ok());
    assert!(state.read_factions_cache(2, ttl).is_ok());
    assert!(state.read_player_rankings_cache(2, ttl).is_ok());
    assert!(state.read_diplomacy_cache(2, ttl).is_ok());
}

#[tokio::test]
async fn player_rankings_reuse_counts_across_expiry_and_discard_racing_paints() {
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for i in 0..30 {
        board.cells[i].faction_id = 1;
        board.set_painter_in_place(i, 0, i as u32 + 1);
    }
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(), board, MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    sqlx::query("INSERT INTO factions(id, season_id, name, color_id, leader_user_id, created_at)
        VALUES (1,1,'青',1,1,'now'), (2,1,'赤',2,2,'now')")
        .execute(&state.pool).await.unwrap();
    for id in 1..=30 {
        sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(?,?,'h',50,1,'now')")
            .bind(id).bind(format!("p{id}")).execute(&state.pool).await.unwrap();
    }
    let poll = || async {
        if let Some((_, at, _)) = state.player_rankings_cache.write().as_mut() {
            *at -= std::time::Duration::from_secs(5);
        }
        let response = get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 65536).await.unwrap();
        serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).unwrap()
    };
    let check = || async {
        let rows = poll().await;
        let expected = state.board.read().collect_painter_counts();
        assert_eq!(rows.len(), expected.len());
        for row in &rows {
            let uid = row["user_id"].as_u64().unwrap() as u32;
            assert_eq!(row["painted_count"], expected[&uid]);
        }
        rows
    };
    assert_eq!(check().await.len(), 30);
    sqlx::query("UPDATE users SET username='変更後', faction_id=2 WHERE id=1")
        .execute(&state.pool).await.unwrap();
    // 同じ12回の期限切れごとに従来の全走査と比較。新経路の走査は初回だけ。
    for _ in 0..12 {
        drop(state.board.write_tick(&[], &[]));
        let rows = check().await;
        assert_eq!(rows[0]["username"], "変更後");
        assert_eq!(rows[0]["faction_name"], "赤");
    }
    assert_eq!(state.board.scans.load(Ordering::Relaxed), 1);

    let ready = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *state.rankings_counted_hook.lock() = Some((ready.clone(), resume.clone()));
    let epoch = state.player_rankings_cache_epoch.load(Ordering::Acquire);
    let (_, rows) = tokio::join!(async {
        ready.notified().await;
        state.board.write().set_painter_in_place(1, 0, 1);
        resume.notify_one();
    }, check());
    assert_eq!(rows[0]["painted_count"], 2);
    assert_eq!(state.player_rankings_cache_epoch.load(Ordering::Acquire), epoch);

    state.board.write().cells[0].color_id = 5;
    check().await;
    state.board.write_tick(&[], &[0]).set_painter_in_place(0, 0, 3);
    check().await;
    state.board.write_tick(&[0], &[]).cells[0].faction_id = 0;
    check().await;
    state.board.write().cells[0].faction_id = 2;
    check().await;
    state.board.write().cells[0].terrain = 0;
    check().await;
    state.board.write().cells[0].terrain = 1;
    check().await;

    *state.board.write() = Board::from_terrain(50, 50, &[1; 2500]);
    state.map_generation.fetch_add(1, Ordering::Release);
    assert!(check().await.is_empty());
}

#[tokio::test]
async fn player_rankings_rejects_mid_secession_state_and_returns_503_on_repeated_conflict() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();
    let now = Utc::now().to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'p1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '旧勢力', 1, 1, ?), (2, 1, '新勢力', 2, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    // 盤面には旧塗り数3マスが記録されている
    {
        let mut b = state.board.write();
        for x in 0..3usize {
            let idx = b.idx(x, 0);
            b.cells[idx].faction_id = 1;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, 0, 1);
        }
    }

    // 1. 分離独立のDB確定〜盤面反映完了の途中（mutation guard 保持中）
    let guard = state.begin_player_rankings_mutation();
    sqlx::query("UPDATE users SET faction_id = 2 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    // 反映途中に呼び出しても新所属+旧塗り数を返さず、再試行可能な 503 を返しキャッシュも汚染しない
    let resp_mid = get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_mid.status(), StatusCode::SERVICE_UNAVAILABLE);
    let ttl = std::time::Duration::from_secs(60);
    assert!(state.read_player_rankings_cache(1, ttl).is_err());

    // 2. 盤面反映完了（1マスを新勢力へ移管し残りをクリア）しガード解放後は一貫した結果が返る
    {
        let mut b = state.board.write();
        let idx0 = b.idx(0, 0);
        b.cells[idx0].faction_id = 2;
        b.cells[idx0].color_id = 2;
        for x in 1..3usize {
            b.set_painter_in_place(x, 0, 0);
        }
    }
    drop(guard);

    let resp_after = get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_after.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_after.into_body(), 1024 * 64)
        .await
        .unwrap();
    let entries: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["faction_name"], "新勢力");
    assert_eq!(entries[0]["painted_count"], 1);
    assert!(state.read_player_rankings_cache(1, ttl).is_ok());
}

#[tokio::test]
async fn player_rankings_returns_503_after_four_consecutive_epoch_conflicts_and_recovers_afterward() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();
    let now = Utc::now().to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'p1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '勢力A', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut b = state.board.write();
        let idx = b.idx(0, 0);
        b.cells[idx].faction_id = 1;
        b.cells[idx].color_id = 1;
        b.cells[idx].layers = 1;
        b.set_painter_in_place(0, 0, 1);
    }

    // 集計開始後からキャッシュ格納判定までに世代が変わる競合を4回連続で注入する
    let conflict_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state_for_hook = Arc::clone(&state);
    let count_for_hook = Arc::clone(&conflict_count);
    *state.player_rankings_before_store_hook.lock() = Some(Box::new(move || {
        let prev = count_for_hook.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if prev < 4 {
            // 最終試行(4回目)の直前に最新盤面へ進めたうえで世代を無効化する
            if prev == 3 {
                let mut b = state_for_hook.board.write();
                let idx1 = b.idx(1, 0);
                b.cells[idx1].faction_id = 1;
                b.cells[idx1].color_id = 1;
                b.cells[idx1].layers = 1;
                b.set_painter_in_place(1, 0, 1);
            }
            state_for_hook.invalidate_factions_cache();
        }
    }));

    // 4回連続で世代競合が起きた場合は最終試行でも古い結果を200で返さず503になり、キャッシュにも残らない
    let resp_503 =
        get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        conflict_count.load(std::sync::atomic::Ordering::Acquire),
        4,
        "再試行上限の4回すべてで世代競合が検証されるべき"
    );
    let ttl = std::time::Duration::from_secs(60);
    assert!(state.read_player_rankings_cache(1, ttl).is_err());

    // 競合解消後は最新結果(2マス)を200で取得でき、キャッシュにも格納される
    let resp_ok =
        get_player_rankings(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_ok.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_ok.into_body(), 1024 * 64)
        .await
        .unwrap();
    let entries: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["painted_count"], 2);
    assert!(state.read_player_rankings_cache(1, ttl).is_ok());
}

#[tokio::test]
async fn season_status_waits_until_board_and_schedule_are_published_together() {
    let state = Arc::new(AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(250, 250, &[1; 62500]), MapGenParams::default_with_seed(1), 1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let switching = state.season_lifecycle_lock.write().await;
    // 新盤面を設置し、新しい日程を反映する前に照会が到着する。
    *state.map_params.write() = MapGenParams::default_with_seed(2);
    let status = season_status(ConnectInfo(addr), State(state.clone()), HeaderMap::new());
    tokio::pin!(status);
    assert!(futures_util::poll!(&mut status).is_pending());
    state.season_id.store(2, Ordering::Release);
    state.season_cycle_id.store(3, Ordering::Release);
    state.game_rules.write().max_ticks = 700;
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    drop(switching);
    let res = status.await;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["season_id"], 2);
    assert_eq!(json["season_number"], 3);
    assert_eq!(json["max_ticks"], 700);
    assert_eq!(json["game_rules"]["max_ticks"], 700);
    assert_eq!(json["map_params"]["seed"], 2);
    assert_eq!(json["phase"], "preparation");
}

#[tokio::test]
async fn season_status_returns_prep_auto_start_at_during_manual_preparation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let expected_start = Utc::now().timestamp() + 3600;
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    state
        .prep_auto_start_at
        .store(expected_start, Ordering::Release);

    let res = season_status(ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["phase"], "preparation");
    assert_eq!(json["next_season_start_unix"], expected_start);
}

#[tokio::test]
async fn list_online_users_returns_sorted_public_entries_and_excludes_anon_stale_and_other_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 2));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. オンライン 0 人時は DB クエリなしで空一覧を返す
    let empty_res = list_online_users(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(empty_res.status(), StatusCode::OK);
    let empty_body = axum::body::to_bytes(empty_res.into_body(), usize::MAX).await.unwrap();
    let empty_json: serde_json::Value = serde_json::from_slice(&empty_body).unwrap();
    assert_eq!(empty_json["online_user_count"], 0);
    assert_eq!(empty_json["users"].as_array().unwrap().len(), 0);

    let now = Utc::now().to_rfc3339();
    // 前シーズン (season_id=1) の勢力10 と 現シーズン (season_id=2) の勢力20・21
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES \
         (10, 1, '旧季勢力', 1, 1, ?), \
         (20, 2, '蒼天党', 40, 1, ?), \
         (21, 2, '翡翠藩', 22, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let now_ts = Utc::now().timestamp();
    let recent_disc = now_ts - 600;
    let stale_disc = now_ts - OFFLINE_RECENT_WINDOW_SECS - 60;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_disconnected_at, created_at) VALUES \
         (1, 'zack', 'secret_hash', 88, 20, NULL, ?), \
         (2, 'alice', 'secret_hash', 77, 21, NULL, ?), \
         (3, 'bob', 'secret_hash', 66, 0, NULL, ?), \
         (4, 'carol', 'secret_hash', 55, 10, NULL, ?), \
         (5, 'offline_user', 'secret_hash', 44, 20, ?, ?), \
         (6, 'stale_offline_user', 'secret_hash', 33, 20, ?, ?), \
         (7, 'never_connected_user', 'secret_hash', 22, 20, NULL, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(recent_disc)
    .bind(&now)
    .bind(stale_disc)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 匿名接続は含まれず、複数タブ(user 1 = 2タブ)は 1 件、削除済み user 999 は除外される
    state.online_count.store(10, Ordering::Release);
    state.anon_online_count.store(3, Ordering::Release);
    let mgen = state.map_generation.load(Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 2);
    state.ws_user_counts.insert((mgen, 2), 1);
    state.ws_user_counts.insert((mgen, 3), 1);
    state.ws_user_counts.insert((mgen, 4), 1);
    state.ws_user_counts.insert((mgen, 999), 1);
    state.invalidate_online_users_cache();

    let res = list_online_users(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    // 直後に別ユーザーを挿入しても 2 秒キャッシュが効くことを確認し、無効化後に反映されることも検証する
    state.ws_user_counts.insert((mgen, 5), 1);
    let cached_res = list_online_users(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(cached_res.status(), StatusCode::OK);
    let cached_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(cached_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(cached_json["online_user_count"], json["online_user_count"]);

    state.invalidate_online_users_cache();
    let refreshed_res = list_online_users(ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(refreshed_res.status(), StatusCode::OK);
    let refreshed_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(refreshed_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(
        refreshed_json["online_user_count"].as_i64().unwrap(),
        json["online_user_count"].as_i64().unwrap() + 1
    );

    assert_eq!(json["online_user_count"], 4);
    let users = json["users"].as_array().unwrap();
    assert_eq!(users.len(), 4);

    // 所属勢力あり (翡翠藩:2, 蒼天党:1) が無所属 (bob:3, carol:4) より前に並び、機密フィールドは含まれない
    assert_eq!(users[0]["user_id"], 2);
    assert_eq!(users[0]["username"], "alice");
    assert_eq!(users[0]["faction_id"], 21);
    assert_eq!(users[0]["faction_name"], "翡翠藩");
    assert_eq!(users[0]["faction_color_id"], 22);
    assert!(users[0].get("ap").is_none());
    assert!(users[0].get("password_hash").is_none());

    assert_eq!(users[1]["user_id"], 1);
    assert_eq!(users[1]["username"], "zack");
    assert_eq!(users[1]["faction_id"], 20);
    assert_eq!(users[1]["faction_name"], "蒼天党");
    assert_eq!(users[1]["faction_color_id"], 40);

    // 無所属および他シーズン勢力所属ユーザーは faction_id = 0, name/color = null となり、ユーザー名順で並ぶ
    assert_eq!(users[2]["user_id"], 3);
    assert_eq!(users[2]["username"], "bob");
    assert_eq!(users[2]["faction_id"], 0);
    assert!(users[2]["faction_name"].is_null());
    assert!(users[2]["faction_color_id"].is_null());

    assert_eq!(users[3]["user_id"], 4);
    assert_eq!(users[3]["username"], "carol");
    assert_eq!(users[3]["faction_id"], 0);
    assert!(users[3]["faction_name"].is_null());
    assert!(users[3]["faction_color_id"].is_null());

    // 20時間以内に切断したオフラインユーザー (user 5) のみが offline_users に含まれ、20時間超前 (user 6)・未記録 (user 7)・オンラインユーザーと重複しない
    assert_eq!(json["offline_user_count"], 1);
    let offline_users = json["offline_users"].as_array().unwrap();
    assert_eq!(offline_users.len(), 1);
    assert_eq!(offline_users[0]["user_id"], 5);
    assert_eq!(offline_users[0]["username"], "offline_user");
    assert_eq!(offline_users[0]["faction_id"], 20);
    assert_eq!(offline_users[0]["faction_name"], "蒼天党");
    assert_eq!(offline_users[0]["faction_color_id"], 40);
    assert_eq!(offline_users[0]["last_disconnected_at"], recent_disc);
    assert!(offline_users[0].get("ap").is_none());
    assert!(offline_users[0].get("password_hash").is_none());
}

#[tokio::test]
async fn list_online_users_returns_offline_users_sorted_by_recent_disconnect_and_merges_pending() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 2));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let now = Utc::now().to_rfc3339();
    let now_ts = Utc::now().timestamp();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES \
         (10, 1, '旧季勢力', 1, 1, ?), \
         (20, 2, '蒼天党', 40, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // user 1: オンライン (DBに直近切断時刻があってもオンライン時は offline_users に出ない)
    // user 2: オフライン (DB last_disconnected_at は20時間超前だが pending が直近 -> 除外されず最上位)
    // user 3: オフライン (20時間以内 -> 2番目)
    // user 4: オフライン (20時間以内の境界内、旧シーズン勢力 -> 3番目, faction_id=0)
    // user 5: オフライン (20時間超前 -> 除外)
    // user 6: オフライン (未記録 NULL -> 除外)
    let ts_u1 = now_ts - 10;
    let ts_u2_db_stale = now_ts - (OFFLINE_RECENT_WINDOW_SECS + 3600);
    let ts_u2_pending = now_ts - 100;
    let ts_u3 = now_ts - 1000;
    let ts_u4_within = now_ts - (OFFLINE_RECENT_WINDOW_SECS - 5);
    let ts_u5_expired = now_ts - (OFFLINE_RECENT_WINDOW_SECS + 5);
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_disconnected_at, created_at) VALUES \
         (1, 'online_u', 'secret', 50, 20, ?, ?), \
         (2, 'pending_newer', 'secret', 50, 0, ?, ?), \
         (3, 'recent_db', 'secret', 50, 20, ?, ?), \
         (4, 'older_db', 'secret', 50, 10, ?, ?), \
         (5, 'expired_fac', 'secret', 50, 20, ?, ?), \
         (6, 'never_free', 'secret', 50, 0, NULL, ?)",
    )
    .bind(ts_u1)
    .bind(&now)
    .bind(ts_u2_db_stale)
    .bind(&now)
    .bind(ts_u3)
    .bind(&now)
    .bind(ts_u4_within)
    .bind(&now)
    .bind(ts_u5_expired)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // オンライン 0 人時でも20時間以内のオフライン一覧が返り、20時間超・NULL は除外されることを確認
    state.record_user_disconnected(2, state.current_season_id(), state.map_generation.load(Ordering::Acquire), ts_u2_pending);
    let res_zero = list_online_users(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(res_zero.status(), StatusCode::OK);
    let body_zero = axum::body::to_bytes(res_zero.into_body(), usize::MAX).await.unwrap();
    let json_zero: serde_json::Value = serde_json::from_slice(&body_zero).unwrap();
    assert_eq!(json_zero["online_user_count"], 0);
    assert_eq!(json_zero["offline_user_count"], 4);
    assert_eq!(json_zero["offline_users"][0]["user_id"], 1); // ts_u1

    // user 1 をオンラインにする
    state.ws_user_counts.insert((state.map_generation.load(Ordering::Acquire), 1), 1);
    state.invalidate_online_users_cache();
    let res = list_online_users(ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["online_user_count"], 1);
    assert_eq!(json["users"].as_array().unwrap().len(), 1);
    assert_eq!(json["users"][0]["user_id"], 1);

    assert_eq!(json["offline_user_count"], 3);
    let off = json["offline_users"].as_array().unwrap();
    assert_eq!(off.len(), 3);
    assert_eq!(off[0]["user_id"], 2);
    assert_eq!(off[0]["last_disconnected_at"], ts_u2_pending);
    assert_eq!(off[1]["user_id"], 3);
    assert_eq!(off[1]["last_disconnected_at"], ts_u3);
    assert_eq!(off[2]["user_id"], 4);
    assert_eq!(off[2]["last_disconnected_at"], ts_u4_within);
    assert_eq!(off[2]["faction_id"], 0);
    assert!(off[2]["faction_name"].is_null());
}

#[tokio::test]
async fn router_rejects_request_exceeding_64kb_body_limit_with_413() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(8);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let mut app = crate::runtime::router::build_app_router(state);

    let oversized_body = vec![b'a'; 65 * 1024];
    let mut req = axum::http::Request::builder()
        .method(axum::http::Method::POST)
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(oversized_body))
        .unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12352))));

    futures_util::future::poll_fn(|cx| {
        <axum::Router as tower::Service<axum::http::Request<axum::body::Body>>>::poll_ready(
            &mut app, cx,
        )
    })
    .await
    .unwrap();
    let resp = <axum::Router as tower::Service<axum::http::Request<axum::body::Body>>>::call(
        &mut app, req,
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn offline_lists_preserve_disconnect_time_when_crossed_with_periodic_flush() {
    let pool = init_memory_db().await.unwrap();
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'off_race_u', 'h', 10, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let sid = state.current_season_id();
    let mgen = state.map_generation.load(Ordering::Acquire);
    let disc_ts = Utc::now().timestamp() - 60;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 公開一覧: DB 読み取り待ち中に pending_last_disconnected がフラッシュ削除されても切断時刻が消えないこと
    state.pending_last_disconnected.insert(1, (sid, mgen, disc_ts));
    let held_conn = state.pool.acquire().await.unwrap();
    let st_pub = Arc::clone(&state);
    let pub_task = tokio::spawn(async move {
        list_online_users(ConnectInfo(addr), State(st_pub), HeaderMap::new()).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    // DB 読み取り前に snapshot 済みなので、ここで pending が消えても復元される
    state.pending_last_disconnected.remove(&1);
    drop(held_conn);
    let pub_resp = pub_task.await.unwrap();
    assert_eq!(pub_resp.status(), StatusCode::OK);
    let pub_body = axum::body::to_bytes(pub_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let pub_json: serde_json::Value = serde_json::from_slice(&pub_body).unwrap();
    assert_eq!(pub_json["offline_user_count"], 1);
    assert_eq!(pub_json["offline_users"][0]["user_id"], 1);
    assert_eq!(pub_json["offline_users"][0]["last_disconnected_at"], disc_ts);

    // 2) 管理一覧: 同様に DB 読み取り待ち中に pending_last_disconnected が削除されても切断時刻が消えないこと
    state.pending_last_disconnected.insert(1, (sid, mgen, disc_ts));
    let held_conn2 = state.pool.acquire().await.unwrap();
    let st_adm = Arc::clone(&state);
    let adm_task = tokio::spawn(async move {
        crate::api::admin_debug::build_admin_debug_accounts(&st_adm).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    state.pending_last_disconnected.remove(&1);
    drop(held_conn2);
    let accounts = adm_task.await.unwrap().expect("管理一覧取得が成功すべきです");
    assert_eq!(accounts[0].id, 1);
    assert_eq!(accounts[0].last_disconnected_at, Some(disc_ts));
}

#[tokio::test]
async fn offline_lists_do_not_attach_old_disconnect_time_across_map_regeneration() {
    let pool = init_memory_db().await.unwrap();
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'old_user', 'h', 10, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let sid = state.current_season_id();
    let old_mgen = state.map_generation.load(Ordering::Acquire);
    let old_disc_ts = Utc::now().timestamp() - 60;
    state
        .pending_last_disconnected
        .insert(1, (sid, old_mgen, old_disc_ts));

    // season_lifecycle_lock.write を保持してマップ再生成中（旧ユーザー削除・新ユーザー id=1 再採番・map_generation++）を模擬する
    let lifecycle_w = state.season_lifecycle_lock.write().await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let st_pub = Arc::clone(&state);
    let pub_task = tokio::spawn(async move {
        list_online_users(ConnectInfo(addr), State(st_pub), HeaderMap::new()).await
    });
    let st_adm = Arc::clone(&state);
    let adm_task = tokio::spawn(async move {
        crate::api::admin_debug::build_admin_debug_accounts(&st_adm).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!pub_task.is_finished(), "公開一覧はマップ再生成の排他完了を待つべきです");
    assert!(!adm_task.is_finished(), "管理一覧はマップ再生成の排他完了を待つべきです");

    // マップ再生成相当: 世代を進め、ユーザーテーブルを入れ替えて別ユーザーが id=1 で再採番される（旧 pending は残存していても世代不一致）
    sqlx::query("DELETE FROM users")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'new_user_after_regen', 'h', 10, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    drop(lifecycle_w);

    // 公開一覧: 新ユーザーに旧ユーザーの切断時刻が結び付かず、オフライン一覧に出ないこと
    let pub_resp = pub_task.await.unwrap();
    assert_eq!(pub_resp.status(), StatusCode::OK);
    let pub_body = axum::body::to_bytes(pub_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let pub_json: serde_json::Value = serde_json::from_slice(&pub_body).unwrap();
    assert_eq!(
        pub_json["offline_user_count"], 0,
        "マップ再生成後の新ユーザーに旧ユーザーの切断時刻が結び付いてはいけません"
    );

    // 管理一覧: 新ユーザーの last_disconnected_at が None のままであること
    let accounts = adm_task.await.unwrap().expect("管理一覧取得が成功すべきです");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].username, "new_user_after_regen");
    assert_eq!(
        accounts[0].last_disconnected_at, None,
        "管理一覧でも旧世代の保留切断時刻が新ユーザーに結び付いてはいけません"
    );
}

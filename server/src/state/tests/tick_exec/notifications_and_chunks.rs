use super::*;

#[tokio::test]
async fn optional_join_rechecks_shared_port_before_next_tick() {
    use axum::{extract::{ConnectInfo, Path, State}, Json};
    for port in [true, false] {
        let state = std::sync::Arc::new(state_with_expiring_alliance_truce().await);
        state.game_rules.write().supply_cut_abandon_ticks = 10;
        for sql in [
            "DELETE FROM war_wait", "DELETE FROM diplomacy_truces", "DELETE FROM diplomacy_wars",
            "DELETE FROM war_members", "DELETE FROM campaigns",
        ] {
            sqlx::query(sql).execute(&state.pool).await.unwrap();
        }
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(), 1, 2, 1, "2026").await.unwrap();
        sqlx::query("INSERT INTO sessions(token,user_id,expires_at_unix,created_at) VALUES(?,3,unixepoch()+3600,?)")
            .bind(crate::auth::hash_session_token("join")).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
        // 1の隣の2の孤立地から3の中核港まで海を通す。2自身の中核は内陸。
        let island = 1011;
        let inland = 5050;
        {
            let mut board = state.board.write();
            for y in 11..=15 {
                board.cells[y * 100 + 11].terrain = 0;
                board.cells[y * 100 + 30].terrain = 0;
            }
            for x in 11..=30 {
                board.cells[1500 + x].terrain = 0;
            }
            board.clear_terrain_topology();
            for idx in [island, inland] {
                board.cells[idx] = board.cells[1020];
                board.cells[idx].set_core(false);
                board.cell_encirclement.insert(idx, crate::board::CellEncirclement {
                    owner_faction_id: 2, ticks: if idx == island { 9 } else { 3 },
                });
            }
        }
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks)
                     VALUES (1,1011,2,9),(1,5050,2,3)")
            .execute(&state.pool).await.unwrap();
        let lose_port = || {
            let mut board = state.board.write();
            board.cells[5030] = board.cells[1030];
            board.cells[1030] = board.cells[1031];
        };
        if !port { lose_port(); }
        let join = || {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert("authorization", "Bearer join".parse().unwrap());
            crate::api::change_campaign(ConnectInfo("127.0.0.1:12345".parse().unwrap()),
                State(state.clone()), headers, Path(war), Json(crate::api::WarAction::Join {
                    expected_immediate: Some(vec![1]), expected_waiting: Some(vec![]),
                }))
        };
        let check = async |expected: Option<u8>| {
            let db: Option<u8> = sqlx::query_scalar("SELECT ticks FROM cell_encirclement WHERE cell_idx=1011")
                .fetch_optional(&state.pool).await.unwrap();
            assert_eq!(db, expected);
            assert_eq!(state.board.read().cell_encirclement.get(&island).map(|e| e.ticks), expected);
        };
        if port {
            sqlx::query("CREATE TRIGGER fail_sync BEFORE DELETE ON cell_encirclement BEGIN SELECT RAISE(ABORT,'test'); END")
                .execute(&state.pool).await.unwrap();
            assert_eq!(join().await.status(), 500);
            check(Some(9)).await;
            sqlx::query("DROP TRIGGER fail_sync").execute(&state.pool).await.unwrap();
        }
        assert_eq!(join().await.status(), 200);
        check((!port).then_some(9)).await;
        assert_eq!(state.board.read().cell_encirclement[&inland].ticks, 3);
        if port {
            lose_port();
            state.execute_hourly_tick(true).await.unwrap();
            check(Some(1)).await;
            assert_eq!(state.board.read().cells[island].faction_id, 2);
        }
    }
}

#[tokio::test]
async fn truce_expiry_shared_port_resets_supply_until_port_loss() {
    for resumes in [true, false] {
        let state = state_with_expiring_alliance_truce().await;
        state.game_rules.write().supply_cut_abandon_ticks = 10;
        if !resumes {
            sqlx::query("DELETE FROM war_wait").execute(&state.pool).await.unwrap();
        }
        // 1の隣の2の孤立地から3の中核港まで海を通す。2自身の中核は内陸。
        let island = 1011;
        let inland = 5050;
        {
            let mut board = state.board.write();
            for y in 11..=15 {
                board.cells[y * 100 + 11].terrain = 0;
                board.cells[y * 100 + 30].terrain = 0;
            }
            for x in 11..=30 {
                board.cells[1500 + x].terrain = 0;
            }
            board.clear_terrain_topology();
            for idx in [island, inland] {
                board.cells[idx] = board.cells[1020];
                board.cells[idx].set_core(false);
                board.cell_encirclement.insert(idx, crate::board::CellEncirclement {
                    owner_faction_id: 2, ticks: 3,
                });
            }
        }
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks)
                     VALUES (1,1011,2,3),(1,5050,2,3)")
            .execute(&state.pool).await.unwrap();
        for step in 1..=2 {
            if step == 2 {
                let mut board = state.board.write();
                board.cells[5030] = board.cells[1030];
                board.cells[1030] = board.cells[1031];
            }
            state.execute_hourly_tick(true).await.unwrap();
            for (idx, expected) in [
                // 平時も同盟領・同盟港経由の補給が効くため、港喪失前(step 1)は0、喪失後(step 2)は1。
                (island, step - 1),
                (inland, 3 + step),
            ] {
                let db: Option<u8> = sqlx::query_scalar(
                    "SELECT ticks FROM cell_encirclement WHERE season_id=1 AND cell_idx=?")
                    .bind(idx as i64).fetch_optional(&state.pool).await.unwrap();
                let memory = state.board.read().cell_encirclement.get(&idx).map(|e| e.ticks);
                assert_eq!(db, memory);
                assert_eq!(db, (expected > 0).then_some(expected), "{resumes} {idx} {step}");
            }
        }
    }
}

#[tokio::test]
async fn truce_expiry_shared_port_includes_late_defensive_ally() {
    for joins in [false, true] {
        let state = state_with_expiring_alliance_truce().await;
        state.game_rules.write().supply_cut_abandon_ticks = 10;
        // 2が離脱し、待機中の3が盟主になる。4の防衛参戦は3の不可侵満了で確定する。
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=2")
            .execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE alliance_members SET designated=1 WHERE faction_id=3")
            .execute(&state.pool).await.unwrap();
        if joins {
            sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)")
                .execute(&state.pool).await.unwrap();
        }
        // 4の中核は内陸。孤立地の補給には3の中核港が必要。
        let island = 1011;
        {
            let mut board = state.board.write();
            for x in 11..=30 {
                board.cells[1100 + x].terrain = 0;
            }
            board.clear_terrain_topology();
            board.cells[island] = board.cells[1040];
            board.cells[island].set_core(false);
            board.cell_encirclement.insert(island, crate::board::CellEncirclement {
                owner_faction_id: 4, ticks: 3,
            });
        }
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks)
                     VALUES (1,1011,4,3)")
            .execute(&state.pool).await.unwrap();

        state.execute_hourly_tick(true).await.unwrap();
        let enemies: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_b FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 ORDER BY faction_b")
            .fetch_all(&state.pool).await.unwrap();
        assert_eq!(enemies, if joins { vec![2, 3, 4] } else { vec![2, 3] });
        let db: Option<u8> = sqlx::query_scalar(
            "SELECT ticks FROM cell_encirclement WHERE season_id=1 AND cell_idx=1011")
            .fetch_optional(&state.pool).await.unwrap();
        let memory = state.board.read().cell_encirclement.get(&island).map(|e| e.ticks);
        assert_eq!(db, memory);
        assert_eq!(db, (!joins).then_some(4), "joins={joins}");
    }
}

#[tokio::test]
async fn bump_board_version_n_returns_monotonic_range() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    assert_eq!(state.bump_board_version_n(3), (1, 3));
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 3);
    assert_eq!(state.bump_board_version_n(0), (4, 4));
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 4);
}

#[tokio::test]
async fn execute_tick_assigns_strictly_increasing_versions_across_4000_cell_chunks() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for c in board.cells.iter_mut().take(4500) {
        c.old_core_faction = 1;
        c.set_old_core_ttl(1);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    let mut rx = state.broadcast_diff_tx.subscribe();
    let ports = state.faction_port_seas_global_version.load(Ordering::Acquire);

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(state.faction_port_seas_global_version.load(Ordering::Acquire), ports);
    assert_eq!(summary.changed_cell_count, 4500);
    assert_eq!(summary.expired_old_cores, 4500);
    {
        let cache = state.snapshot_cache.read();
        let snapshot = cache.as_ref().unwrap();
        assert_eq!(snapshot.version, 2);
        let raw = crate::timelapse::reconstruct_frame_raw_from_chain(100, 100, &snapshot.gz_bytes, &[]).unwrap();
        assert_eq!(raw, state.board.read().as_bytes_le().as_ref());
    }

    let mut diff_versions = Vec::new();
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_CELL_DIFF) && frame.len() >= 9 {
            let ver = u64::from_le_bytes(frame[1..9].try_into().unwrap());
            diff_versions.push(ver);
        }
    }
    assert_eq!(
        diff_versions,
        vec![1, 2],
        "4,000セル超の分割差分は厳密単調増加のバージョンを割り当てるべきです"
    );
    assert_eq!(state.snapshot_version.load(Ordering::Acquire), 2);
}

#[tokio::test]
async fn flush_dirty_chunks_restores_dirty_flags_when_cancelled_before_commit() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // いったん全チャンクをフラッシュしてダーティフラグをクリア
    let initial_flushed = state.flush_dirty_chunks().await.unwrap();
    assert!(initial_flushed > 0);
    assert!(state.board.read().take_dirty_chunks().is_empty());

    // 1チャンクをダーティにし、フラッシュ用 Future を1回だけポーリングして即ドロップ（キャンセル模擬）
    state.board.read().mark_chunk_dirty(10, 10);
    {
        let mut fut = Box::pin(state.flush_dirty_chunks_locked());
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let _ = std::future::Future::poll(fut.as_mut(), &mut cx);
    }

    // キャンセル後もダーティフラグが復元されていること
    let remaining_dirty = state.board.read().take_dirty_chunks();
    assert_eq!(remaining_dirty, vec![0]);

    // 正常完了時は復元されずクリアされたままになること
    state.board.read().mark_chunk_dirty_ids(&remaining_dirty);
    let flushed = state.flush_dirty_chunks().await.unwrap();
    assert_eq!(flushed, 1);
    assert!(state.board.read().take_dirty_chunks().is_empty());
}

#[tokio::test]
async fn tick_sync_and_phase_sync_broadcast_ap_unchanged_sentinel() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let mut bcast_rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();

    let mut found_tick_sync = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_TICK_SYNC) && frame.len() >= 26 {
            let ap = u32::from_le_bytes(frame[6..10].try_into().unwrap());
            assert_eq!(
                ap, AP_UNCHANGED,
                "全体ブロードキャストの tick_sync は AP_UNCHANGED を送信するべきです"
            );
            found_tick_sync = true;
        }
    }
    assert!(found_tick_sync, "OP_SERVER_TICK_SYNC が送信されるべきです");

    // フェーズ自動同期の broadcast_phase_sync でも AP_UNCHANGED が送られる
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    assert!(state.sync_phase_transition_if_needed(Utc::now()).await);
    let mut found_phase_sync = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_TICK_SYNC) && frame.len() >= 26 {
            let ap = u32::from_le_bytes(frame[6..10].try_into().unwrap());
            assert_eq!(
                ap, AP_UNCHANGED,
                "全体ブロードキャストの phase_sync は AP_UNCHANGED を送信するべきです"
            );
            found_phase_sync = true;
        }
    }
    assert!(found_phase_sync, "フェーズ同期で OP_SERVER_TICK_SYNC が送信されるべきです");
}

#[tokio::test]
async fn tick_persists_changed_chunks_in_same_transaction_with_clean_dirty_flags() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 22,
    };
    let mut board = Board::from_terrain(500, 500, &vec![1u8; 500 * 500]);
    let core_idx = board.idx(20, 20);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 4;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    let adj_idx = board.idx(21, 20);
    board.cells[adj_idx].faction_id = 1;
    board.cells[adj_idx].color_id = 4;
    board.cells[adj_idx].layers = 1;
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 4, 1, 2, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let summary = state.execute_hourly_tick(true).await.unwrap();
    assert!(summary.changed_cell_count >= 1);
    assert!(
        state.board.read().dirty_chunk_ids().is_empty(),
        "ティック後は同一TX保存により dirty_chunks が空であるべきです"
    );

    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(
        reloaded.cells[reloaded.idx(21, 20)].assimilation_ticks(),
        1
    );
    // 保存チャンクと並行して圧縮したスナップショットも同じ確定盤面を表す。
    let cache = state.snapshot_cache.read();
    let snapshot = cache.as_ref().unwrap();
    let raw = crate::timelapse::reconstruct_frame_raw_from_chain(
        500, 500, &snapshot.gz_bytes, &[],
    ).unwrap();
    assert_eq!(raw, reloaded.as_bytes_le().as_ref());
}

#[tokio::test]
async fn persist_user_notifications_for_season_skips_stale_season() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 0, 10, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let unread_notif = AppState::build_bulk_user_notifications(
        &[1],
        "join_request",
        "要対応通知",
        "旧シーズン通知",
        Some("join_request"),
        Some(99),
        None,
    );
    // アクティブシーズン（1）では保存されること
    assert_eq!(
        state
            .persist_user_notifications_for_season(1, &unread_notif)
            .await,
        1
    );

    // シーズンが進んだ後、旧シーズンへの遅延保存は行わない。
    state.season_id.store(2, Ordering::Release);
    assert_eq!(
        state
            .persist_user_notifications_for_season(1, &unread_notif)
            .await,
        0
    );


    let count_s1: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(count_s1, 1, "旧シーズン向けの遅延永続化は抑止されるべきです");

    let count_s2: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(count_s2, 0, "新シーズンへ旧通知が混入しないべきです");
}

#[tokio::test]
async fn persist_user_notifications_for_season_with_gen_skips_stale_map_generation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'gen_n1', 'h', 0, 10, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let items = AppState::build_bulk_user_notifications(
        &[1],
        "faction",
        "旧世代通知",
        "再生成前の通知",
        None,
        None,
        None,
    );
    let old_gen = state.map_generation.load(Ordering::Acquire);
    state.map_generation.fetch_add(1, Ordering::Release);

    assert_eq!(
        state
            .persist_user_notifications_for_season_with_gen(1, Some(old_gen), &items)
            .await,
        0
    );
    let cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cnt, 0, "map_generation 更新後の遅延通知は永続化されないべきです");
}

#[tokio::test]
async fn hourly_tick_decrements_and_expires_truces_and_clears_extinct_faction_truces() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (fid, x, y) in [(1u16, 10usize, 10usize), (2u16, 20usize, 20usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    // 勢力3は中核なしのため初回 Tick で滅亡解散される
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 't_u1', 'h', 10, 1, ?), (2, 't_u2', 'h', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '甲国', 1, 1, 1, 1, 1, ?), (2, 1, '乙国', 2, 2, 1, 1, 1, ?), (3, 1, '滅亡予定国', 3, 0, 0, 0, 1, ?)")
        .bind(&now)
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
    // (1, 2): 残り 2 Tick、(1, 3): 残り 1 Tick（勢力3は滅亡するため満了通知ではなく解散削除されるべき）
    sqlx::query("INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 2, ?), (1, 1, 3, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(1, "tok_t1".to_string(), tx1);

    sqlx::query("INSERT INTO alliance_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,1,2)").execute(&state.pool).await.unwrap();
    // 1回目 Tick: (1, 3) は滅亡解散で消え、(1, 2) は残り 1 Tick に減算
    state.execute_hourly_tick(true).await.unwrap();
    let rem_after_1: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_after_1, Some(1));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT remaining_ticks FROM alliance_cooldowns")
        .fetch_one(&state.pool).await.unwrap(), 1);
    let extinct_truce_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_truces WHERE faction_b = 3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(extinct_truce_cnt, 0);
    // 1回目では truce_expired は届かない
    while let Ok(frame) = rx1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            assert_ne!(ev["type"], "truce_expired", "滅亡解散の停戦に対して truce_expired は送信されないべきです");
        }
    }

    // 2回目 Tick: (1, 2) が満了して削除・ログ・truce_expired イベント配信される
    state.execute_hourly_tick(true).await.unwrap();
    let rem_after_2: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert!(rem_after_2.is_none());
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_cooldowns")
        .fetch_one(&state.pool).await.unwrap(), 0);

    let mut saw_truce_expired = false;
    while let Ok(frame) = rx1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "truce_expired" {
                assert_eq!(ev["faction_a"], 1);
                assert_eq!(ev["faction_b"], 2);
                saw_truce_expired = true;
            }
        }
    }
    assert!(saw_truce_expired, "満了時に当事者へ truce_expired イベントが送られるべきです");

    let dip_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'diplomacy' ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(dip_logs.iter().any(|s| s == "「甲国」↔「乙国」停戦満了"));
    assert!(!dip_logs.iter().any(|s| s.contains("滅亡予定国")));
}

#[tokio::test]
async fn dispatch_core_attacked_alert_enforces_cooldown_atomically_across_direct_calls() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 1. オフライン時（WS配信もPush投入も0件）はリアルタイム配信クールダウンがロールバックされるが、
    //    DB通知自体は連続呼び出しでも30秒クールダウンで重複生成されないこと
    let (offline_notifs, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[10, 10]],
        1,
    );
    assert_eq!(offline_notifs.len(), 1);
    assert!(
        !state.core_attack_alert_cooldown.contains_key(&(2, 1)),
        "配信・Push投入ともに0件ならクールダウンを消費しないべきです"
    );
    let (offline_dup, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[11, 10]],
        1,
    );
    assert!(
        offline_dup.is_empty(),
        "オフライン時でも連続侵略のDB通知は30秒クールダウンで重複抑止されるべきです"
    );

    // 2. オンライン時: 1回目の呼び出しが配信・通知生成し、直後の2回目はクールダウンで抑止されること
    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_atomic".to_string(), tx_def);
    state.core_attack_db_notify_cooldown.clear();

    let (first, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[11, 10]],
        1,
    );
    let (second, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &[[12, 10]],
        1,
    );
    assert_eq!(first.len(), 1);
    assert!(second.is_empty(), "クールダウン期間内の重複呼び出しは抑止されるべきです");
    assert!(state.core_attack_alert_cooldown.contains_key(&(2, 1)));
    assert!(rx_def.try_recv().is_ok());
    assert!(rx_def.try_recv().is_err(), "WSイベントは1回だけ送信されるべきです");

    // 3. 期限切れクールダウンが既に存在する場合も、オフライン時は直前の期限切れ値へ復元されること
    let expired = Instant::now() - std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS + 5);
    state.core_attack_alert_cooldown.insert((3, 1), expired);
    let (offline_with_prev, _) = state.dispatch_core_attacked_alert(
        &[999],
        3,
        1,
        "攻撃国",
        &[[20, 20]],
        1,
    );
    assert_eq!(offline_with_prev.len(), 1);
    assert_eq!(
        state.core_attack_alert_cooldown.get(&(3, 1)).map(|v| *v),
        Some(expired),
        "既存期限切れエントリーは未配信時に直前の値へ復元されるべきです"
    );
}

#[tokio::test]
async fn dispatch_core_attacked_alert_reports_total_count_above_highlight_cap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx_def, mut rx_def) = mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_over_cap".to_string(), tx_def);

    let cells: Vec<[u16; 2]> = (0..crate::db::MAX_LOG_HIGHLIGHT_CELLS)
        .map(|i| [(i % 100) as u16, (i / 100) as u16])
        .collect();
    let (notifs, _) = state.dispatch_core_attacked_alert(
        &[2],
        2,
        1,
        "攻撃国",
        &cells,
        620,
    );
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].message, "「攻撃国」に領土を 620 マス奪われました！");

    let frame = rx_def.try_recv().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "core_attacked");
    assert_eq!(ev["captured_count"], 620);
    assert_eq!(
        ev["cells"].as_array().map(|a| a.len()),
        Some(crate::db::MAX_LOG_HIGHLIGHT_CELLS)
    );
}

#[tokio::test]
async fn flush_dirty_chunks_counts_painter_only_updates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 初期盤面のダーティチャンクを先にフラッシュしてから painter のみの更新を測る
    let _ = state.flush_dirty_chunks().await.unwrap();
    {
        let mut b = state.board.write();
        b.set_painter_in_place(5, 5, 42);
    }
    let flushed = state.flush_dirty_chunks().await.unwrap();
    assert_eq!(flushed, 1, "painter チャンクのみの保存も件数に含まれるべきです");
}

#[tokio::test]
async fn simultaneous_alliance_defense_and_separate_ceasefire_broadcast_one_campaign_change() {
    let state = state_with_expiring_alliance_truce().await;
    let now = Utc::now().to_rfc3339();
    // 1と3の不可侵満了と同じTickで、別の戦争（1と4）の個別停戦が発効する。
    let mut tx = state.pool.begin().await.unwrap();
    crate::db::wars::declare(&mut tx, 1, 1, 4, &now).await.unwrap();
    sqlx::query("INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick) VALUES (1, 0, 1, 4, 1)")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let mut rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();
    let mut changes = 0;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if event["type"] == "campaign_changed" {
                changes += 1;
            }
        }
    }
    let notices: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM user_notifications WHERE user_id = 1 AND kind IN ('ceasefire', 'war') ORDER BY kind",
    )
    .fetch_all(&state.pool).await.unwrap();
    assert_eq!(notices, ["ceasefire", "war"]);
    assert_eq!(changes, 1);
}

#[tokio::test]
async fn issue10_same_tick_truce_expiry_and_joint_ceasefire_suppresses_war_start_log_and_notice() {
    let state = state_with_expiring_alliance_truce().await;
    for sql in ["DELETE FROM war_wait", "DELETE FROM diplomacy_wars", "DELETE FROM war_members", "DELETE FROM campaigns"] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(), 1, 1, 2, "2026").await.unwrap();
    let events = "SELECT event FROM campaign_events WHERE war_id=? ORDER BY id";
    let initial: Vec<String> = sqlx::query_scalar(events).bind(war).fetch_all(&state.pool).await.unwrap();
    assert_eq!(initial.len(), 1);
    // 同じTickで一括停戦が発効する予約を入れる（advance内で membership_clock が +1 されて 1 になる）
    sqlx::query("INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick) VALUES (1, ?, 1, 2, 1)")
        .bind(war).execute(&state.pool).await.unwrap();

    let (sender, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(3, "truce_test".to_string(), sender);
    state.execute_hourly_tick(true).await.unwrap();

    assert_eq!(sqlx::query_scalar::<_, String>(events).bind(war).fetch_all(&state.pool).await.unwrap(), initial);
    let ends: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM timelapse_events WHERE kind='war_ended'")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(ends, vec![(1, 2)]);
    let mut expiry = None;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if event["type"] == "truce_expired" {
                expiry = Some(event);
            }
        }
    }
    let expiry = expiry.unwrap();
    assert_eq!(expiry["resumed"], false);
    assert_eq!(expiry["remaining_ticks"], 20);
    let events: Vec<(String, String)> = sqlx::query_as(
        "SELECT kind,payload_json FROM timelapse_events
         WHERE kind IN ('war_joined','war_pair_started','truce_expired')",
    ).fetch_all(&state.pool).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "truce_expired");
    let payload: serde_json::Value = serde_json::from_str(&events[0].1).unwrap();
    assert_eq!(payload["resumed_war"], false);
    assert!(payload["defender"].is_null());
    assert_eq!(payload["joining"], false);
    assert_eq!(payload["remaining_ticks"], 20);

    // 確定後は (1, 3) は交戦しておらず、一括停戦による不可侵が再付与されていること
    let war_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_count, 0, "一括停戦発効後に (1, 3) の交戦が残ってはいけません");

    let new_truce: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = 1 AND faction_a = 1 AND faction_b = 3",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(new_truce, Some(20), "一括停戦発効による不可侵再付与(20Tick)が維持されるべきです");

    // 「自動参戦」ログと「交戦を開始しました」通知が出ていないこと
    let resume_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%自動参戦%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(resume_log_count, 0, "確定時に交戦していない相手への自動参戦ログは記録されてはいけません");

    let war_start_notifs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND message LIKE '%交戦を開始しました%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_start_notifs, 0, "確定時に交戦していない相手へ交戦開始通知を出してはいけません");
}

#[tokio::test]
async fn truce_expiry_records_actual_defender_or_additional_pair() {
    for (already_active, skipped) in [(false, false), (true, false), (false, true)] {
        let state = state_with_expiring_alliance_truce().await;
        if already_active {
            sqlx::query(
                "INSERT INTO war_members(war_id,fid,name,attacking,joined) VALUES(1,4,'Other',1,1)",
            )
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id) VALUES(1,3,4,4,'2026',1)")
                .execute(&state.pool).await.unwrap();
        }
        if skipped {
            sqlx::query("DELETE FROM war_wait")
                .execute(&state.pool)
                .await
                .unwrap();
        }
        state.execute_hourly_tick(true).await.unwrap();
        let rows: Vec<(String,i64,i64,i64,i64)> = sqlx::query_as(
            "SELECT kind,faction_a,faction_b,json_extract(payload_json,'$.faction_id'),json_extract(payload_json,'$.targets[0]')
             FROM timelapse_events WHERE kind IN ('war_joined','war_pair_started')")
            .fetch_all(&state.pool).await.unwrap();
        let kind = if already_active {
            "war_pair_started"
        } else {
            "war_joined"
        };
        let expiry:(bool,Option<i64>,bool)=sqlx::query_as("SELECT json_extract(payload_json,'$.resumed_war'),json_extract(payload_json,'$.defender'),json_extract(payload_json,'$.joining') FROM timelapse_events WHERE kind='truce_expired'").fetch_one(&state.pool).await.unwrap();
        assert_eq!(
            expiry,
            (
                !skipped,
                (!skipped).then_some(3),
                !already_active && !skipped
            )
        );
        let logs:Vec<(i64,i64,String)>=sqlx::query_as("SELECT faction_id,target_faction_id,summary FROM player_logs WHERE category='war' AND summary LIKE '停戦満了：%'").fetch_all(&state.pool).await.unwrap();
        if skipped {
            assert!(rows.is_empty() && logs.is_empty());
            continue;
        }
        assert_eq!(
            logs,
            vec![(
                3,
                1,
                if already_active {
                    "停戦満了：追加交戦開始"
                } else {
                    "停戦満了：防衛戦争に自動参戦"
                }
                .to_string()
            )]
        );
        assert_eq!(rows, vec![(kind.to_string(), 3, 1, 3, 1)]);
    }
}

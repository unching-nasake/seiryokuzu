use super::*;

#[tokio::test]
async fn phase_change_to_active_in_endgame_records_boost_once_and_tick_does_not_duplicate() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    // 終盤ティック帯で Frozen -> Active へ手動切替すると終盤ブースト発動ログが1件記録される
    apply_phase_override_change_at(&state, Some(SeasonPhase::Active), Utc::now())
        .await
        .unwrap();
    assert!(state.endgame_boost_active.load(Ordering::Acquire));

    let count_after_phase: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(count_after_phase, 1);

    // 続いて AP 設定変更・ティック進行を実行しても二重記録されない
    state.cache_admin_session(
        "adm_phase_boost_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_phase_boost_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let mut next_ap = state.current_ap_config();
    next_ap.refill_min = 7;
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(AdminConfigUpdate { config: next_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    state.execute_hourly_tick(true).await.unwrap();

    let count_final: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(count_final, 1, "終盤ブースト発動ログは1件のまま維持されるべきです");
}

#[tokio::test]
async fn rules_config_start_minute_change_clears_last_tick_hour_for_same_hour_refill() {
    use chrono::{TimeZone, Timelike};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.season_start_minute = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_hour', 'h', 10, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let jst = crate::season::jst_offset();
    let t_1400 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r1 = state
        .execute_scheduled_tick(
            false,
            t_1400.timestamp() / 60,
            Some((t_1400.timestamp() / 3600, t_1400.hour())),
            t_1400,
        )
        .await
        .unwrap();
    assert!(r1.is_some());
    assert!(crate::db::load_setting(&state.pool, "last_tick_hour")
        .await
        .is_some());

    // 14:05 に開幕分を 0 -> 30 に変更する
    state.cache_admin_session(
        "adm_sched_reset".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_sched_reset"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let gen_before = state.tick_schedule_reset_gen.load(Ordering::Acquire);
    let mut next_rules = state.current_game_rules();
    next_rules.season_start_minute = 30;
    let resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(next_rules),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        state.tick_schedule_reset_gen.load(Ordering::Acquire),
        gen_before + 1
    );
    assert_eq!(
        crate::db::load_setting(&state.pool, "last_tick_hour").await,
        None,
        "開幕分変更時は last_tick_hour がリセットされるべきです"
    );
    // 固定日時のテストなので、ルール変更時の補完禁止境界も 14:05 変更相当（14:06）へ合わせる
    *state.tick_catchup_min_minute.write() =
        Some((t_1400 + chrono::Duration::minutes(5)).timestamp() / 60 + 1);

    // 同じ 14時台の 14:30 スロットでも AP 補充がスキップされず実行されること
    let t_1430 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r2 = state
        .execute_scheduled_tick(
            false,
            t_1430.timestamp() / 60,
            Some((t_1430.timestamp() / 3600, t_1430.hour())),
            t_1430,
        )
        .await
        .unwrap();
    assert!(r2.is_some(), "14:30 の定期ティックが実行されるべきです");

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 30, "14:00(+10) と 14:30(+10) の両方で補充されるべきです");
}

#[tokio::test]
async fn phase_and_rules_exiting_endgame_boost_emit_event() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }
    state.endgame_boost_active.store(true, Ordering::Release);

    state.cache_admin_session(
        "adm_boost_exit".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_boost_exit"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) admin_set_phase("preparation") で終盤ブースト解除 -> endgame_boost_updated ブロードキャスト
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let resp = admin_set_phase(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(DevPhasePayload {
            entity_generation: Some(state.current_entity_generation().await.unwrap()),
            phase: "preparation".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));

    let mut found_boost_ev = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "endgame_boost_updated" {
                    assert_eq!(ev["effective_max_ap"], 100);
                    assert_eq!(ev["endgame_boost"], false);
                    found_boost_ev = true;
                }
            }
        }
    }
    assert!(found_boost_ev, "endgame_boost_updated イベントが配信されるべきです");

    // 2) auto モードの終盤ブースト中に rules_config 開幕時刻変更で Preparation へ遷移した場合も解除される
    *state.phase_override.write() = None;
    *state.manual_tick_offset.write() = 0;
    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = 202611;
        rules.season_start_day = 21; // 土曜 00:00 JST
        rules.season_start_hour = 0;
        rules.season_start_minute = 0;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    state.endgame_boost_active.store(true, Ordering::Release);

    let jst = crate::season::jst_offset();
    // 日曜 20:00 JST（土曜00:00開幕基準なら Tick 44 / 48 で終盤）を月曜 00:00 JST 開幕（= 準備フェーズ）へ変更
    let sun_2000 = jst
        .with_ymd_and_hms(2026, 11, 22, 20, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mut next_rules = state.current_game_rules();
    next_rules.season_start_day = 23; // 月曜 00:00 JST（日曜 20:00 JST は準備フェーズ）
    apply_rules_config_change_at(&state, next_rules, sun_2000)
        .await
        .unwrap();
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
}

#[tokio::test]
async fn get_faction_detail_requires_auth_and_same_faction_membership() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "det_l1", "tok_det_l1").await;
    let _m1 = insert_test_user(&state.pool, "det_m1", "tok_det_m1").await;
    let _l2 = insert_test_user(&state.pool, "det_l2", "tok_det_l2").await;
    let _solo = insert_test_user(&state.pool, "det_solo", "tok_det_solo").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l1"),
        Json(CreateFactionPayload { name: "詳細確認国A".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Json(CreateFactionPayload { name: "詳細確認国B".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '詳細確認国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_m1"),
        Path(fid_a),
    )
    .await;

    // 未ログイン -> 401
    let anon_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Path(fid_a),
    )
    .await;
    assert_eq!(anon_resp.status(), StatusCode::UNAUTHORIZED);

    // 無所属 -> 403
    let solo_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_solo"),
        Path(fid_a),
    )
    .await;
    assert_eq!(solo_resp.status(), StatusCode::FORBIDDEN);

    // 他勢力メンバー -> 403
    let other_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Path(fid_a),
    )
    .await;
    assert_eq!(other_resp.status(), StatusCode::FORBIDDEN);

    // 存在しない勢力IDでも 403（存在有無を漏らさない）
    let missing_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_l2"),
        Path(99999),
    )
    .await;
    assert_eq!(missing_resp.status(), StatusCode::FORBIDDEN);

    // 自勢力メンバー -> 200（members と allow_auto_paint が返る）
    let member_resp = get_faction_detail(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_det_m1"),
        Path(fid_a),
    )
    .await;
    assert_eq!(member_resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(member_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["id"], fid_a);
    assert!(json["allow_auto_paint"].is_boolean());
    assert_eq!(json["members"].as_array().unwrap().len(), 2);

    // 唯一の接続を占有して認証待ちの間に盤面を進めても、再集計により矛盾のない 200 を返す。
    let conn = state.pool.acquire().await.unwrap();
    let read = get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers("tok_det_m1"), Path(fid_a));
    tokio::pin!(read);
    assert!(futures_util::poll!(&mut read).is_pending());
    {
        let _board = state.board.write();
        state.bump_board_version_n(1);
    }
    drop(conn);
    let reagg_resp = read.await;
    assert_eq!(reagg_resp.status(), StatusCode::OK);
    let reagg_body = axum::body::to_bytes(reagg_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let reagg_json: serde_json::Value = serde_json::from_slice(&reagg_body).unwrap();
    assert_eq!(reagg_json["id"], fid_a);
    assert_eq!(reagg_json["members"].as_array().unwrap().len(), 2);

    state.cache_user_session("stale".into(), 1, Utc::now().timestamp() + 3600);
    let stale = get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers("stale"), Path(fid_a)).await;
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);

}

#[tokio::test]
async fn board_snapshot_cache_reuses_same_version_and_refreshes_on_version_bump_or_clear() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let resp1 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let ver1 = resp1
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver1, "0");
    let cached_at_1 = state.snapshot_cache.read().as_ref().unwrap().cached_at;

    // 同一バージョンのまま TTL 2 秒以内の再取得ではキャッシュが再利用される
    let resp_same =
        board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp_same.status(), StatusCode::OK);
    let ver_same = resp_same
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver_same, "0");
    let cached_at_same = state.snapshot_cache.read().as_ref().unwrap().cached_at;
    assert_eq!(
        cached_at_1, cached_at_same,
        "同一バージョンの再取得ではキャッシュが再利用されるべきです"
    );

    // 単セル塗抹相当で snapshot_version が進んだ場合は古いキャッシュを返さず再生成する
    state.bump_board_version_n(1);
    let resp2 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let ver2 = resp2
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver2, "1", "バージョン進行後は古いキャッシュを返さず最新スナップショットを再構築するべきです");

    // 明示的キャッシュ破棄（clear_snapshot_cache）後も再構築される
    state.clear_snapshot_cache();
    let resp3 = board_snapshot(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let ver3 = resp3
        .headers()
        .get("x-snapshot-version")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(ver3, "1", "clear_snapshot_cache() 後は新しいバージョンで再構築されるべきです");
    assert!(state.snapshot_cache.read().is_some());
}

#[tokio::test]
async fn notification_history_mutations_wait_for_announced_rows() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr = ConnectInfo("127.0.0.1:9000".parse::<SocketAddr>().unwrap());
    let session = rand::random::<u128>().to_string();
    let uid = insert_test_user(&state.pool, "通知順序", &session).await;
    for clear in [false, true] {
        // 参加承認等の WS が届いた直後、対応する履歴がまだ保存されていない。
        let announced = state.begin_notification_save();
        let mutation = async {
            let headers = logout_headers(&session);
            if clear {
                clear_notifications(addr, State(state.clone()), headers).await
            } else {
                mark_notifications_read(addr, State(state.clone()), headers,
                    Json(MarkNotificationsReadPayload { all: true, ids: None })).await
            }
        };
        tokio::pin!(mutation);
        tokio::select! {
            biased;
            _ = &mut mutation => panic!("通知保存より先に全件操作が完了した"),
            _ = std::future::ready(()) => {}
        }
        assert_eq!(announced.receiver_count(), 2);
        assert!(state.season_lifecycle_lock.try_write().is_ok());
        // 全件操作の開始後に発生した通知の保存は待たない。
        let _later = state.begin_notification_save();
        let rows = AppState::build_bulk_user_notifications(
            &[uid], "join_request", "参加承認", "参加申請が承認されました", None, None, None,
        );
        state.persist_user_notifications_for_season_with_gen_result(1, None, &rows).await.unwrap();
        drop(announced);
        let response = tokio::time::timeout(std::time::Duration::from_secs(3), mutation).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (remaining, unread) = crate::db::list_user_notifications(&state.pool, 1, uid, 30).await.unwrap();
        assert_eq!(unread, 0);
        assert_eq!(remaining.len(), if clear { 0 } else { 1 });
    }
}

#[tokio::test]
async fn notification_history_mutations_skip_new_generation_and_do_not_block_id_reads() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let addr = ConnectInfo("127.0.0.1:9000".parse::<SocketAddr>().unwrap());
    let session = rand::random::<u128>().to_string();
    let uid = insert_test_user(&state.pool, "通知切替", &session).await;
    let first = state.begin_notification_save();
    let second = state.begin_notification_save();
    let clear = clear_notifications(addr, State(state.clone()), logout_headers(&session));
    tokio::pin!(clear);
    tokio::select! {
        biased;
        _ = &mut clear => panic!("保存待ちの削除が完了した"),
        _ = std::future::ready(()) => {}
    }
    assert_eq!(first.receiver_count(), 2);
    assert_eq!(second.receiver_count(), 2);
    drop(second);
    // ID 指定の操作は保存済みの対象に限られるため、待機も書き込みロックの競合もない。
    let by_id = mark_notifications_read(
        addr, State(state.clone()), logout_headers(&session),
        Json(MarkNotificationsReadPayload { all: false, ids: Some(vec![1]) }),
    );
    let response = tokio::time::timeout(std::time::Duration::from_secs(3), by_id).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    {
        let _switch = state.season_lifecycle_lock.try_write().unwrap();
        state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
    let rows = AppState::build_bulk_user_notifications(&[uid], "info", "新しい盤面", "", None, None, None);
    crate::db::insert_user_notifications(&state.pool, 1, &rows).await.unwrap();
    drop(first);
    assert_eq!(clear.await.status(), StatusCode::CONFLICT);
    let (_, unread) = crate::db::list_user_notifications(&state.pool, 1, uid, 30).await.unwrap();
    assert_eq!(unread, 1);
}

#[tokio::test]
async fn notifications_api_lifecycle_auth_validation_and_ws_sync() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_lead = insert_test_user(&state.pool, "notif_lead", "tok_n_lead").await;
    let u_member = insert_test_user(&state.pool, "notif_mem", "tok_n_mem").await;
    let u_app = insert_test_user(&state.pool, "notif_app", "tok_n_app").await;
    let u_enemy = insert_test_user(&state.pool, "notif_enemy", "tok_n_enemy").await;

    let addr_for = |octet: u8| -> SocketAddr {
        format!("198.51.100.{}:12345", octet).parse().unwrap()
    };
    let auth_headers = |tok: &str| {
        let mut h = HeaderMap::new();
        h.insert("cookie", HeaderValue::from_str(&format!("seiryokuzu_session={}", tok)).unwrap());
        h.insert("x-logout-id", HeaderValue::from_str(&hash_session_token(&format!("logout:{tok}"))).unwrap());
        h
    };

    // 1) 未認証時は一覧・既読・履歴削除すべて 401
    assert_eq!(
        list_notifications(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
            Query(ListNotificationsQuery { limit: None }),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        mark_notifications_read(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
            Json(MarkNotificationsReadPayload { all: true, ids: None }),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        clear_notifications(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            HeaderMap::new(),
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // 許可制勢力 F1（u_lead + 一般メンバー u_member）と敵勢力 F2（u_enemy）を準備
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, join_policy, created_at) VALUES (1, 1, '通知テスト国', 5, ?, 1, ?), (2, 1, '敵対テスト国', 10, ?, 0, ?)",
    )
    .bind(u_lead)
    .bind(&now)
    .bind(u_enemy)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, ?, 0, ?), (1, ?, 0, ?), (2, ?, 0, ?)",
    )
    .bind(u_lead)
    .bind(&now)
    .bind(u_member)
    .bind(&now)
    .bind(u_enemy)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id IN (?, ?)")
        .bind(u_lead)
        .bind(u_member)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 2 WHERE id = ?")
        .bind(u_enemy)
        .execute(&state.pool)
        .await
        .unwrap();

    // u_lead のマルチタブ WS チャネルを2本登録
    let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_lead, "tok_n_lead".to_string(), tx1);
    state.register_ws_user_sender(u_lead, "tok_n_lead".to_string(), tx2);

    // 2) u_app が参加申請 -> 管理者 u_lead のみ action_kind="join_request" が永続化される
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_n_app"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    while rx1.try_recv().is_ok() {}
    while rx2.try_recv().is_ok() {}

    // 共有Cookieだけが別タブで変わった場合も、識別子の欠落時も読み書きしない。
    for missing in [false, true] {
        let mut stale = auth_headers("tok_n_lead");
        if missing {
            stale.remove("x-logout-id");
        } else {
            stale.insert("x-logout-id", auth_headers("tok_n_mem")["x-logout-id"].clone());
        }
        let addr = ConnectInfo(addr_for(12));
        let app = State(state.clone());
        assert_eq!(list_notifications(addr, app.clone(), stale.clone(),
            Query(ListNotificationsQuery { limit: None })).await.status(), StatusCode::CONFLICT);
        assert_eq!(mark_notifications_read(addr, app.clone(), stale.clone(),
            Json(MarkNotificationsReadPayload { all: true, ids: None })).await.status(), StatusCode::CONFLICT);
        assert_eq!(clear_notifications(addr, app, stale).await.status(), StatusCode::CONFLICT);
    }
    assert!(rx1.try_recv().is_err() && rx2.try_recv().is_err());

    let list_resp = list_notifications(
        ConnectInfo(addr_for(3)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Query(ListNotificationsQuery { limit: None }),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_body["unread_count"], 1);
    assert_eq!(list_body["items"].as_array().unwrap().len(), 1);
    let item0 = &list_body["items"][0];
    assert_eq!(item0["kind"], "join_request");
    assert_eq!(item0["action_kind"], "join_request");
    assert_eq!(item0["action_target_id"], u_app);
    assert_eq!(item0["read"], false);
    let nid = item0["id"].as_i64().unwrap();

    // 申請者本人には他人の申請通知は見えないこと
    let app_list_resp = list_notifications(
        ConnectInfo(addr_for(4)),
        State(state.clone()),
        auth_headers("tok_n_app"),
        Query(ListNotificationsQuery { limit: None }),
    )
    .await;
    let app_body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(app_list_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(app_body["items"].as_array().unwrap().len(), 0);

    // 3) 不正ペイロードは 400 Bad Request（上限超過を含む）
    for bad_payload in [
        MarkNotificationsReadPayload { all: false, ids: None },
        MarkNotificationsReadPayload { all: false, ids: Some(vec![]) },
        MarkNotificationsReadPayload { all: false, ids: Some(vec![0]) },
        MarkNotificationsReadPayload {
            all: false,
            ids: Some((1..=(crate::db::MAX_NOTIF_TOTAL as i64 + 1)).collect()),
        },
    ] {
        assert_eq!(
            mark_notifications_read(
                ConnectInfo(addr_for(5)),
                State(state.clone()),
                auth_headers("tok_n_mem"),
                Json(bad_payload),
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
    }

    // 3.5) 全カテゴリ合計上限（120件）のID一括指定は 200 OK で受理される
    assert_eq!(
        mark_notifications_read(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_n_mem"),
            Json(MarkNotificationsReadPayload {
                all: false,
                ids: Some((1..=(crate::db::MAX_NOTIF_TOTAL as i64)).collect()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 4) ID指定既読 -> 両タブ WS に notifications_read が即時配信される
    let read_resp = mark_notifications_read(
        ConnectInfo(addr_for(6)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Json(MarkNotificationsReadPayload {
            all: false,
            ids: Some(vec![nid]),
        }),
    )
    .await;
    assert_eq!(read_resp.status(), StatusCode::OK);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("notifications_read が全接続に届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_read");
        assert_eq!(ev["all"], false);
        assert_eq!(ev["ids"][0], nid);
    }

    // 5) 履歴全削除 -> 両タブ WS に notifications_cleared (up_to_id 付き) が届き DB から消える
    let clr_resp = clear_notifications(
        ConnectInfo(addr_for(7)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
    )
    .await;
    assert_eq!(clr_resp.status(), StatusCode::OK);
    let clr_bytes = axum::body::to_bytes(clr_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let clr_json: serde_json::Value = serde_json::from_slice(&clr_bytes).unwrap();
    let clr_up_to = clr_json["up_to_id"].as_i64().unwrap();
    assert!(clr_up_to >= nid);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("notifications_cleared が全接続に届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_cleared");
        assert_eq!(ev["up_to_id"], clr_up_to);
    }
    let (_, unread_after_clear) = crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
        .await
        .unwrap();
    assert_eq!(unread_after_clear, 0);

    // 5b) 全既読の up_to_id はコミット時点の上限に固定され、後続の新着IDより小さい
    let mut tx_old = state.pool.begin().await.unwrap();
    let _ = crate::db::insert_user_notifications_in_tx(
        &mut tx_old,
        1,
        &[crate::db::NewUserNotification {
            user_id: u_lead,
            kind: "war".to_string(),
            title: "旧通知".to_string(),
            message: "old".to_string(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        }],
    )
    .await
    .unwrap();
    let old_nid = crate::db::max_user_notification_id(&mut tx_old, 1, u_lead)
        .await
        .unwrap();
    tx_old.commit().await.unwrap();
    let read_all_resp = mark_notifications_read(
        ConnectInfo(addr_for(8)),
        State(state.clone()),
        auth_headers("tok_n_lead"),
        Json(MarkNotificationsReadPayload {
            all: true,
            ids: None,
        }),
    )
    .await;
    assert_eq!(read_all_resp.status(), StatusCode::OK);
    let read_all_bytes = axum::body::to_bytes(read_all_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let read_all_json: serde_json::Value = serde_json::from_slice(&read_all_bytes).unwrap();
    let read_up_to = read_all_json["up_to_id"].as_i64().unwrap();
    assert_eq!(read_up_to, old_nid);
    let mut tx_new = state.pool.begin().await.unwrap();
    let _ = crate::db::insert_user_notifications_in_tx(
        &mut tx_new,
        1,
        &[crate::db::NewUserNotification {
            user_id: u_lead,
            kind: "war".to_string(),
            title: "新着通知".to_string(),
            message: "new".to_string(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        }],
    )
    .await
    .unwrap();
    let new_nid = crate::db::max_user_notification_id(&mut tx_new, 1, u_lead)
        .await
        .unwrap();
    tx_new.commit().await.unwrap();
    assert!(new_nid > read_up_to);
    for rx in [&mut rx1, &mut rx2] {
        let f = rx.try_recv().expect("全既読 notifications_read が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "notifications_read");
        assert_eq!(ev["all"], true);
        assert_eq!(ev["up_to_id"], read_up_to);
    }
    let (items_after, unread_after) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(unread_after, 1);
    assert!(items_after.iter().any(|i| i.id == old_nid && i.read));
    assert!(items_after.iter().any(|i| i.id == new_nid && !i.read));

    // 後続ステップのために 5b で追加した通知を片付ける
    assert_eq!(
        clear_notifications(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for rx in [&mut rx1, &mut rx2] {
        let _ = rx.try_recv();
    }

    // 6) 承認解決時に管理者の要対応参加申請通知が自動既読化され、申請者には参加承認が永続化される
    let u_app2 = insert_test_user(&state.pool, "notif_app2", "tok_n_app2").await;
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(11)),
            State(state.clone()),
            auth_headers("tok_n_app2"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_before_acc) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(lead_unread_before_acc, 1);

    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = 1 AND user_id = ?",
    )
    .bind(u_app2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr_for(8)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
            Path((1, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_after_acc) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(
        lead_unread_after_acc, 0,
        "参加承認後に管理者の要対応参加申請通知が自動既読化されるべきです"
    );
    let (app_items, app_unread) = crate::db::list_user_notifications(&state.pool, 1, u_app2, 60)
        .await
        .unwrap();
    assert_eq!(app_unread, 1);
    assert_eq!(app_items[0].title, "参加承認");

    // 7) 停戦提案・却下で、権限者(u_lead)のみ action_kind="ceasefire_offer"、一般メンバー(u_member)は None、却下で自動既読化される
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(9)),
            State(state.clone()),
            {
                let mut h = auth_headers("tok_n_enemy");
                h.insert("x-expected-user-id", u_enemy.to_string().parse().unwrap());
                h.insert("x-expected-faction-id", HeaderValue::from_static("2"));
                h
            },
            Json(CeasefireProposePayload {
                expected_war: Some((None, now.clone())),
                target_faction_id: 1,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (lead_cf_items, lead_cf_unread) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(lead_cf_unread, 1);
    assert_eq!(lead_cf_items[0].action_kind.as_deref(), Some("ceasefire_offer"));
    assert_eq!(lead_cf_items[0].action_target_id, Some(2));

    let (mem_cf_items, _) = crate::db::list_user_notifications(&state.pool, 1, u_member, 60)
        .await
        .unwrap();
    let mem_prop = mem_cf_items
        .iter()
        .find(|n| n.title == "停戦提案")
        .expect("一般メンバーにも停戦提案通知は記録されるべきです");
    assert!(
        mem_prop.action_kind.is_none(),
        "停戦権限のないメンバーには action_kind を付けないべきです"
    );

    let cf_id: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 2 AND to_faction_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_n_lead"),
            Path(cf_id),
            Json(CeasefireRespondPayload {
                accept: false,
                expected_proposal_id: None,
                expected_terms_version: None,
                terms_display_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let (_, lead_unread_after_rej) =
        crate::db::list_user_notifications(&state.pool, 1, u_lead, 60)
            .await
            .unwrap();
    assert_eq!(
        lead_unread_after_rej, 0,
        "停戦却下後に要対応 ceasefire_offer はサーバー側でも自動既読化されるべきです"
    );
    let (enemy_items, _) = crate::db::list_user_notifications(&state.pool, 1, u_enemy, 60)
        .await
        .unwrap();
    assert_eq!(enemy_items[0].title, "停戦却下");
}

#[tokio::test]
async fn season_status_and_admin_me_return_online_user_count_excluding_anon_and_multi_tab() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 匿名2接続 + ユーザー1が2タブ + ユーザー2が1タブ（総接続5、ログイン中ユニーク2人）
    state.online_count.store(5, Ordering::Release);
    state.anon_online_count.store(2, Ordering::Release);
    let mgen = state.map_generation.load(Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 2);
    state.ws_user_counts.insert((mgen, 2), 1);

    state.cache_admin_session(
        "adm_online_cnt".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_online_cnt"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let season_res = season_status(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(season_res.status(), StatusCode::OK);
    let season_body = axum::body::to_bytes(season_res.into_body(), usize::MAX).await.unwrap();
    let season_json: serde_json::Value = serde_json::from_slice(&season_body).unwrap();
    assert_eq!(season_json["online_count"], 5);
    assert_eq!(season_json["online_user_count"], 2);
    assert!(
        season_json["season_end_unix"].is_i64(),
        "season_status は season_end_unix を整数で返すべきです"
    );

    let admin_res = admin_me(ConnectInfo(addr), State(state), adm_headers).await;
    assert_eq!(admin_res.status(), StatusCode::OK);
    let admin_body = axum::body::to_bytes(admin_res.into_body(), usize::MAX).await.unwrap();
    let admin_json: serde_json::Value = serde_json::from_slice(&admin_body).unwrap();
    assert_eq!(admin_json["online_count"], 5);
    assert_eq!(admin_json["online_user_count"], 2);
}

#[tokio::test]
async fn season_status_reports_invite_required_without_exposing_secret() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let state_open = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        params.clone(),
        1,
    ));
    let res_open = season_status(ConnectInfo(addr), State(state_open), HeaderMap::new()).await;
    assert_eq!(res_open.status(), StatusCode::OK);
    let body_open = axum::body::to_bytes(res_open.into_body(), usize::MAX).await.unwrap();
    let json_open: serde_json::Value = serde_json::from_slice(&body_open).unwrap();
    assert_eq!(json_open["invite_required"], false);

    let mut cfg = test_config();
    cfg.invite_code = Some("secret-invite-xyz".to_string());
    let state_inv = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let res_inv = season_status(ConnectInfo(addr), State(state_inv), HeaderMap::new()).await;
    assert_eq!(res_inv.status(), StatusCode::OK);
    let body_inv = axum::body::to_bytes(res_inv.into_body(), usize::MAX).await.unwrap();
    let text_inv = String::from_utf8_lossy(&body_inv);
    assert!(!text_inv.contains("secret-invite-xyz"));
    let json_inv: serde_json::Value = serde_json::from_slice(&body_inv).unwrap();
    assert_eq!(json_inv["invite_required"], true);
    assert!(json_inv["turnstile_site_key"].is_null());
}

#[tokio::test]
async fn season_status_reports_turnstile_site_key_without_exposing_secret() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut cfg = test_config();
    cfg.turnstile_site_key = Some("site-key-public-123".to_string());
    cfg.turnstile_secret_key = Some("secret-key-private-999".to_string());
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));

    let res = season_status(ConnectInfo(addr), State(state), HeaderMap::new()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("secret-key-private-999"));
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["turnstile_site_key"], "site-key-public-123");
}

#[tokio::test]
async fn faction_name_max_len_is_capped_at_16() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    assert_eq!(state.current_faction_name_max_len(), 16);

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let _u1 = insert_test_user(&state.pool, "len16_u1", "tok_len16_u1").await;
    let _u2 = insert_test_user(&state.pool, "len16_u2", "tok_len16_u2").await;

    // 17文字の勢力名は拒否される
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_len16_u1"),
            Json(CreateFactionPayload {
                name: "あいうえおかきくけこさしすせそたち".into(),
                color_id: 1,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 16文字の勢力名は作成できる
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_len16_u2"),
            Json(CreateFactionPayload {
                name: "あいうえおかきくけこさしすせそた".into(),
                color_id: 2,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn secede_from_faction_protects_origin_core_and_dissolve_or_transfer_sets_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "ext_l", "tok_ext_l").await;
    let rebel = insert_test_user(&state.pool, "ext_r", "tok_ext_r").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_l"),
            Json(CreateFactionPayload {
                name: "存続保護国".into(),
                color_id: 5,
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
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_r"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 唯一の中核(10,10)の塗り記録を rebel にし、leader 所有の非中核(11,10)のみ残すと、
    // (10,10) は元勢力残留用に保護されるため新勢力の中核が確保できず 409 拒否される
    {
        let mut b = state.board.write();
        b.set_painter_in_place(10, 10, rebel as u32);
        let idx_n = b.idx(11, 10);
        b.cells[idx_n].faction_id = orig_fid as u16;
        b.cells[idx_n].color_id = 5;
        b.cells[idx_n].layers = 1;
        b.set_painter_in_place(11, 10, leader as u32);
        b.mark_chunk_dirty(11, 10);
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 2, core_count = 1 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev = state.board.read().preview_secession(orig_fid as u16, rebel as u32, min_pct, max_pct);
    let confirm_tok = crate::api::secession::secession_confirmation_token(
        "tok_ext_r",
        state.current_season_id(),
        rebel,
        orig_fid,
        min_pct,
        max_pct,
        prev.estimated_min_secede_cells,
        prev.estimated_max_secede_cells,
    );
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_r"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "拒否新国".into(),
                expected_ap_cost: Some(500),
                color_id: 14,
                confirmation_token: Some(confirm_tok.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // rebel が非中核4マス(12..=15, 10)を追加保有し、管理設定で持ち出し割合を 50〜50% へ変更すると
    // 記録5マスの50%=3マスを持ち出しつつ、(10,10)の中核1マスを元勢力に残して存続・開戦する
    {
        let mut b = state.board.write();
        for x in 12usize..=15 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 5;
            b.cells[idx].layers = 5;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 6, core_count = 1 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut custom_rules = state.current_game_rules();
    custom_rules.secession_min_cluster = 0;
    custom_rules.secession_ap_cost = 0;
    custom_rules.secession_min_ticks = 0;
    custom_rules.secession_territory_min_pct = 50;
    custom_rules.secession_territory_max_pct = 50;
    assert!(custom_rules.validate().is_ok());
    *state.game_rules.write() = custom_rules;

    let mut invalid_rules = custom_rules;
    invalid_rules.secession_territory_min_pct = 70;
    invalid_rules.secession_territory_max_pct = 40;
    assert!(invalid_rules.validate().is_err());

    let prev_50 = state.board.read().preview_secession(orig_fid as u16, rebel as u32, 50, 50);
    let confirm_tok_50 = crate::api::secession::secession_confirmation_token(
        "tok_ext_r",
        state.current_season_id(),
        rebel,
        orig_fid,
        50,
        50,
        prev_50.estimated_min_secede_cells,
        prev_50.estimated_max_secede_cells,
    );
    let resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ext_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "存続分離国".into(),
            expected_ap_cost: Some(0),
            color_id: 14,
            confirmation_token: Some(confirm_tok_50),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["origin_extinct"], false);
    assert_eq!(body["war_declared"], true);
    assert_eq!(body["seceded_cells"], 3);

    // 元勢力存続＆中核(10,10)残留＆(10,10)のrebel記録クリア
    let orig_cores: Option<i64> =
        sqlx::query_scalar("SELECT core_count FROM factions WHERE id = ?")
            .bind(orig_fid)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert_eq!(orig_cores, Some(1));
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, orig_fid as u16);
        assert!(b.cells[b.idx(10, 10)].is_core());
        assert_eq!(b.painter_at(10, 10), 0);
    }

    // 解散・勢力主移譲でも設立クールダウンが付与されることを検証
    // 1) leader の既存クールダウンを消してから移譲ではなく、新規ユーザー3人目で移譲→元勢力主へCD付与確認
    let u3 = insert_test_user(&state.pool, "ext_u3", "tok_ext_u3").await;
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_u3"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query("DELETE FROM faction_create_cooldowns WHERE user_id = ?")
        .bind(leader)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        transfer_faction_leader(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_l"),
            Path(orig_fid),
            Json(TransferLeaderPayload { target_user_id: u3 }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let leader_cd_after_transfer: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(leader)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        leader_cd_after_transfer,
        Some(custom_rules.faction_create_cooldown_ticks as i64)
    );

    // 2) u3 のクールダウンが空の状態で解散すると u3 にクールダウンが付与されること
    sqlx::query("DELETE FROM faction_create_cooldowns WHERE user_id = ?")
        .bind(u3)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ext_u3"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let u3_cd_after_dissolve: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u3)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        u3_cd_after_dissolve,
        Some(custom_rules.faction_create_cooldown_ticks as i64)
    );
}

#[tokio::test]
async fn update_game_rules_clamps_and_clears_existing_old_core_ttl_on_board() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx_high = board.idx(10, 10);
    let idx_low = board.idx(11, 10);
    board.cells[idx_high].old_core_faction = 9;
    board.cells[idx_high].set_old_core_ttl(8);
    board.cells[idx_low].old_core_faction = 9;
    board.cells[idx_low].set_old_core_ttl(3);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let target_cid = state.board.read().chunk_id(10, 10);

    // 1. old_core_ttl_ticks を 10 -> 5 に短縮すると、上限超のセルのみ 5 にクランプされ DB にも保存される
    let mut short_rules = state.current_game_rules();
    short_rules.old_core_ttl_ticks = 5;
    apply_rules_config_change_at(&state, short_rules, Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx_high].old_core_faction, 9);
        assert_eq!(b.cells[idx_high].old_core_ttl(), 5);
        assert_eq!(b.cells[idx_low].old_core_faction, 9);
        assert_eq!(b.cells[idx_low].old_core_ttl(), 3);
    }
    let saved_blob_1: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?")
            .bind(target_cid as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let mut verify_board_1 = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    verify_board_1
        .load_chunk_bytes(target_cid, &saved_blob_1)
        .unwrap();
    assert_eq!(verify_board_1.cells[idx_high].old_core_ttl(), 5);
    assert_eq!(verify_board_1.cells[idx_low].old_core_ttl(), 3);

    // 2. old_core_ttl_ticks を 0（無効）に変更すると、既存の旧中核履歴が即座に全消去され DB にも保存される
    let mut zero_rules = short_rules;
    zero_rules.old_core_ttl_ticks = 0;
    apply_rules_config_change_at(&state, zero_rules, Utc::now())
        .await
        .unwrap();

    {
        let b = state.board.read();
        assert_eq!(b.cells[idx_high].old_core_faction, 0);
        assert_eq!(b.cells[idx_high].old_core_ttl(), 0);
        assert_eq!(b.cells[idx_low].old_core_faction, 0);
        assert_eq!(b.cells[idx_low].old_core_ttl(), 0);
    }
    let saved_blob_2: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?")
            .bind(target_cid as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let mut verify_board_2 = Board::from_terrain(100, 100, &vec![0u8; 100 * 100]);
    verify_board_2
        .load_chunk_bytes(target_cid, &saved_blob_2)
        .unwrap();
    assert_eq!(verify_board_2.cells[idx_high].old_core_faction, 0);
    assert_eq!(verify_board_2.cells[idx_high].old_core_ttl(), 0);
    assert_eq!(verify_board_2.cells[idx_low].old_core_faction, 0);
    assert_eq!(verify_board_2.cells[idx_low].old_core_ttl(), 0);
}

#[tokio::test]
async fn rename_faction_validates_name_uniqueness_and_phase() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader_uid = insert_test_user(&state.pool, "rnv_leader", "tok_rnv_leader").await;
    let other_uid = insert_test_user(&state.pool, "rnv_other", "tok_rnv_other").await;
    let addr: SocketAddr = "127.0.0.1:12400".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rnv_leader"),
            Json(CreateFactionPayload {
                name: "検証勢力".into(),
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
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '検証勢力'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (1, '他勢力', 2, ?, ?)",
    )
    .bind(other_uid)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) バリデーションエラー（空文字・上限超過）は 400、重複は 409
    let empty_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "   ".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(empty_res.status(), StatusCode::BAD_REQUEST);

    let too_long_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "あ".repeat(17),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(too_long_res.status(), StatusCode::BAD_REQUEST);

    let dup_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "他勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(dup_res.status(), StatusCode::CONFLICT);

    // 2) 準備フェーズ・凍結フェーズは 403 Forbidden
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    let prep_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "新検証勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(prep_res.status(), StatusCode::FORBIDDEN);

    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let frozen_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rnv_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "新検証勢力".into(),
            expected_name: Some("検証勢力".into()),
        }),
    )
    .await;
    assert_eq!(frozen_res.status(), StatusCode::FORBIDDEN);
}

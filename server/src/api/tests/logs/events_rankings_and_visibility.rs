use super::*;

#[tokio::test]
async fn config_changes_entering_endgame_boost_record_boost_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 25;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 30;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 0;
        ap.endgame_ap_multiplier = 2.0;
    }

    state.cache_admin_session(
        "adm_boost_cfg_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_boost_cfg_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) ap_config 更新で終盤ブーストを発動させる
    let mut next_ap = state.current_ap_config();
    next_ap.endgame_threshold_pct = 20;
    let resp_ap = admin_update_ap_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminConfigUpdate { config: next_ap, patch: None }),
    )
    .await;
    assert_eq!(resp_ap.status(), StatusCode::OK);

    // 2) rules_config 更新で一時解除→再突入させる
    let mut mid_rules = state.current_game_rules();
    mid_rules.tick_interval_minutes = 30;
    mid_rules.max_ticks = 1440;
    apply_rules_config_change_at(&state, mid_rules, Utc::now())
        .await
        .unwrap();
    let mut boost_rules = mid_rules;
    boost_rules.tick_interval_minutes = 1440;
    boost_rules.max_ticks = 30;
    apply_rules_config_change_at(&state, boost_rules, Utc::now())
        .await
        .unwrap();

    let boost_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        boost_count, 2,
        "ap_config / rules_config 変更でブースト突入した際にそれぞれ発動ログが記録されるべきです"
    );
}

#[tokio::test]
async fn request_join_faction_notifies_applicant_with_public_log_updated() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_leader = insert_test_user(&state.pool, "req_leader", "tok_req_leader").await;
    let u_app = insert_test_user(&state.pool, "req_app", "tok_req_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_req_leader"),
        Json(CreateFactionPayload { name: "申請先勢力".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE leader_user_id = ?")
        .bind(u_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let set_resp = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_req_leader"),
        Path(fid),
        Json(FactionSettingsPayload {
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: Some(1),
            color_id: None,
        }),
    )
    .await;
    assert_eq!(set_resp.status(), StatusCode::OK);

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_app, "tok_req_app".to_string(), tx_app);

    let req_resp = request_join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_req_app"),
        Path(fid),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    let mut got_log_updated = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "public_log_updated" {
                got_log_updated = true;
            }
        }
    }
    assert!(
        got_log_updated,
        "参加申請送信時、申請者本人のWSにも public_log_updated が通知されるべきです"
    );
}

#[tokio::test]
async fn get_player_logs_treats_deleted_cached_user_as_anonymous() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let uid = insert_test_user(&state.pool, "ghost_u", "tok_ghost_u").await;
    // キャッシュに乗せた後、セッションを破棄して同じIDを別利用者に再利用する。
    assert_eq!(state.resolve_active_user_session("tok_ghost_u").await, Some(uid));
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();

    sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(uid).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, 'replacement', 'h', 30, 0, ?)")
        .bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, uid, "ghost_u", 1, "faction", "申請ログ").with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    )
    .await;

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let resp = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ghost_u"),
        axum::extract::Query(LogsQuery {
            category: None,
            limit: Some(20),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["logs"].as_array().unwrap().is_empty(),
        "DB 上から削除済みのユーザーに対して非公開ログが返らないべきです"
    );
}

#[tokio::test]
async fn player_and_admin_logs_resolve_live_and_historical_faction_metadata() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 2));
    let now = Utc::now().to_rfc3339();

    // シーズン2の生存勢力（id=1）: faction_history は旧名・旧色、factions は最新名・最新色 → factions 側を優先
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 2, '新・翡翠藩', 9, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_history (season_id, faction_id, name, color_id) VALUES (2, 1, '旧・翡翠藩', 3)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // シーズン2の滅亡・削除済み勢力（id=2）: faction_history のみに存在
    sqlx::query(
        "INSERT INTO faction_history (season_id, faction_id, name, color_id) VALUES (2, 2, '滅亡桜国', 14)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // シーズン1の勢力（id=1）: 別シーズンで同一 faction_id でもシーズン1の履歴名・色を返す
    sqlx::query(
        "INSERT INTO faction_history (season_id, faction_id, name, color_id) VALUES (1, 1, '前季蒼天党', 22)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 10, "s1_u", 1, "territory", "(1, 1) の空き地を塗った (-1 AP)"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 0, "システム", 0, "system", "シーズン2開始"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 20, "extinct_u", 2, "territory", "(2, 2) の空き地を塗った (-1 AP)"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(2, 30, "live_u", 1, "territory", "(3, 3) の空き地を塗った (-1 AP)"),
    ).await;

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    let player_res = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(10),
                before_id: None,
                after_id: None,
                scope: None,
                faction_id: None,
                q: None,
                order: Some("desc".into()),
            }),
        )
        .await,
    )
    .await;
    let p_logs = player_res["logs"].as_array().unwrap();
    assert_eq!(p_logs.len(), 3);

    // 生存勢力は factions の最新名・色が優先される
    assert_eq!(p_logs[0]["faction_id"], 1);
    assert_eq!(p_logs[0]["faction_name"], "新・翡翠藩");
    assert_eq!(p_logs[0]["faction_color_id"], 9);

    // 滅亡・削除済み勢力は faction_history から解決される
    assert_eq!(p_logs[1]["faction_id"], 2);
    assert_eq!(p_logs[1]["faction_name"], "滅亡桜国");
    assert_eq!(p_logs[1]["faction_color_id"], 14);

    // 無所属・システム（faction_id = 0）はフィールド省略
    assert_eq!(p_logs[2]["faction_id"], 0);
    assert!(p_logs[2].get("faction_name").is_none());
    assert!(p_logs[2].get("faction_color_id").is_none());

    state.cache_admin_session(
        "adm_meta_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_meta_tok"));

    let filtered = parse(admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("territory".into()), limit: Some(10),
            before_id: None, after_id: None, faction_id: Some(1),
            visibility: None, season_id: Some(0), q: Some("空き地".into()),
            order: Some("asc".into()),
        }),
    ).await).await;
    let rows = filtered["logs"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["season_id"], 1);
    assert_eq!(rows[1]["season_id"], 2);

    let admin_res = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            axum::extract::Query(AdminLogsQuery {
                category: None,
                limit: Some(10),
                before_id: None,
                after_id: None,
                faction_id: None,
                visibility: None,
                season_id: Some(0),
                q: None,
                order: Some("desc".into()),
            }),
        )
        .await,
    )
    .await;
    let a_logs = admin_res["logs"].as_array().unwrap();
    assert_eq!(a_logs.len(), 4);
    assert_eq!(a_logs[0]["season_id"], 2);
    assert_eq!(a_logs[0]["faction_name"], "新・翡翠藩");
    assert_eq!(a_logs[0]["faction_color_id"], 9);
    assert_eq!(a_logs[1]["season_id"], 2);
    assert_eq!(a_logs[1]["faction_name"], "滅亡桜国");
    assert_eq!(a_logs[1]["faction_color_id"], 14);
    assert_eq!(a_logs[2]["season_id"], 2);
    assert!(a_logs[2].get("faction_name").is_none());
    assert_eq!(a_logs[3]["season_id"], 1);
    assert_eq!(a_logs[3]["faction_name"], "前季蒼天党");
    assert_eq!(a_logs[3]["faction_color_id"], 22);
}

#[tokio::test]
async fn get_player_logs_returns_highlight_cells_when_present_and_omits_when_absent() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let u1 = insert_test_user(&state.pool, "hl_api_u", "tok_hl_api").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "hl_api_u", 0, "territory", "(5, 5) の空き地を塗った (-1 AP)"),
    ).await;
    let hl_json = crate::db::serialize_highlight_cells(&[[10, 20], [11, 20]]).unwrap();
    crate::db::insert_player_log(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "hl_api_u", 0, "territory", "2 マス塗った (-2 AP)").with_visibility(crate::db::LOG_VISIBILITY_PUBLIC).with_cells(Some(&hl_json)),
    )
    .await
    .unwrap();

    let resp = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_hl_api"),
        axum::extract::Query(LogsQuery {
            category: Some("territory".into()),
            limit: Some(10),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let logs = body["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 2);

    // 降順なので先頭が highlight_cells 付きの複数選択ログ、2件目が通常ログ
    assert_eq!(logs[0]["highlight_cells"], serde_json::json!([[10, 20], [11, 20]]));
    assert!(
        logs[1].get("highlight_cells").is_none(),
        "通常ログでは highlight_cells フィールドが省略されるべきです: {:?}",
        logs[1]
    );
}

#[tokio::test]
async fn faction_protection_ticks_decrement_and_expire_with_log_and_notifications() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    state.cache_admin_session(
        "adm_tick_prot".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_tick_prot"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut rules_2 = crate::board::GameRulesConfig::default();
    rules_2.faction_protection_ticks = 2;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(rules_2),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let u1 = insert_test_user(&state.pool, "prot_tick_u1", "tok_pt_1").await;
    let u2 = insert_test_user(&state.pool, "prot_tick_u2", "tok_pt_2").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pt_1"),
            Json(CreateFactionPayload {
                name: "満了検証国".into(),
                color_id: 1,
                x: Some(30),
                y: Some(30),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '満了検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_pt_2"),
            Path(fid1),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 滅亡予定の空勢力（保護1だが盤面に中核0）を作成し、同Tickで解散されても誤通知しないことを確認
    let now = Utc::now().to_rfc3339();
    let u3 = insert_test_user(&state.pool, "prot_tick_u3", "tok_pt_3").await;
    sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, protection_remaining_ticks, created_at) VALUES (1, '滅亡保護国', 3, ?, 1, 1, 1, 1, ?)",
    )
    .bind(u3)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let fid_ext: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '滅亡保護国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
        .bind(fid_ext)
        .bind(u3)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
        .bind(fid_ext)
        .bind(u3)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx1, mut rx1) = tokio::sync::mpsc::channel(16);
    let _conn1 = state.register_ws_user_sender(u1, "tok_pt_1".to_string(), tx1);

    // Tick 1: 満了検証国は 2 -> 1（満了ログなし）、滅亡保護国は解散されて満了通知は出ない
    state.execute_hourly_tick(true).await.unwrap();
    let rem1: i64 =
        sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = ?")
            .bind(fid1)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(rem1, 1);
    let notif_cnt_after_1: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = '保護期間終了'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(notif_cnt_after_1, 0);

    // Tick 2: 満了検証国が 1 -> 0 で満了し、公開ログ・WSイベント・永続通知が生成される
    let mut bcast_rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();
    let rem2: i64 =
        sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = ?")
            .bind(fid1)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(rem2, 0);

    let mut saw_hourly_exp = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "hourly_tick" {
                assert_eq!(ev["expired_protections"], 1);
                saw_hourly_exp = true;
            }
        }
    }
    assert!(saw_hourly_exp);

    let mut saw_direct_prot_exp = false;
    while let Ok(frame) = rx1.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "protection_expired" {
                assert_eq!(ev["faction_id"], fid1);
                assert_eq!(ev["faction_name"], "満了検証国");
                saw_direct_prot_exp = true;
            }
        }
    }
    assert!(saw_direct_prot_exp, "対象勢力メンバーへ protection_expired イベントが届くべきです");

    let exp_log: Option<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE faction_id = ? AND category = 'faction' AND summary LIKE '%保護期間が終了した'",
    )
    .bind(fid1)
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        exp_log.as_deref(),
        Some("勢力「満了検証国」の設立後保護期間が終了した")
    );

    let notif_rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT user_id, kind, message FROM user_notifications WHERE title = '保護期間終了' ORDER BY user_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        notif_rows,
        vec![
            (u1, "faction".into(), "自勢力「満了検証国」の設立後保護期間が終了しました".into()),
            (u2, "faction".into(), "自勢力「満了検証国」の設立後保護期間が終了しました".into()),
        ]
    );
}

#[tokio::test]
async fn player_rankings_counts_cells_sorts_and_ignores_unowned_or_deleted_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let u1 = insert_test_user(&pool, "rank_u1", "tok_ru1").await;
    let u2 = insert_test_user(&pool, "rank_u2", "tok_ru2").await;
    let u3 = insert_test_user(&pool, "rank_u3", "tok_ru3").await;
    let u_del = insert_test_user(&pool, "rank_del", "tok_rdel").await;

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'ランキング藩', 4, ?, 1, 5, 1, 1, ?)",
    )
    .bind(u1)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id IN (?, ?)")
        .bind(u1)
        .bind(u2)
        .execute(&pool)
        .await
        .unwrap();

    // u2: 3マス, u1: 2マス, u3: 0マス(空き地誤記録1マス), u_del: 1マス(後でDBから削除)
    for (x, y, fid, painter) in [
        (10usize, 10usize, 1u16, u1 as u32),
        (11, 10, 1, u1 as u32),
        (12, 10, 1, u2 as u32),
        (13, 10, 1, u2 as u32),
        (14, 10, 1, u2 as u32),
        (15, 10, 1, u_del as u32),
        (16, 10, 0, u3 as u32), // 空き地はカウント外
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = if fid > 0 { 4 } else { 0 };
        board.cells[idx].layers = if fid > 0 { 1 } else { 0 };
        board.set_painter_in_place(x, y, painter);
    }
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(u_del)
        .execute(&pool)
        .await
        .unwrap();

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let resp = get_player_rankings(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list: Vec<serde_json::Value> = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["user_id"], u2);
    assert_eq!(list[0]["username"], "rank_u2");
    assert_eq!(list[0]["painted_count"], 3);
    assert_eq!(list[0]["faction_name"], "ランキング藩");
    assert_eq!(list[0]["faction_color_id"], 4);

    assert_eq!(list[1]["user_id"], u1);
    assert_eq!(list[1]["painted_count"], 2);
}

#[tokio::test]
async fn rapid_join_leave_suppresses_duplicate_notifications_and_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "spam_leader", "tok_spam_l").await;
    let member = insert_test_user(&state.pool, "spam_member", "tok_spam_m").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.32.0.{}:12345", last).parse().unwrap()
    };

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_spam_l"),
            Json(CreateFactionPayload {
                name: "入退室テスト国".into(),
                color_id: 10,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '入退室テスト国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(32);
    state.register_ws_user_sender(leader, "tok_spam_l".to_string(), tx_l);

    // 1回目の参加・脱退: メンバー通知および行動ログが発生する
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(2)),
            State(state.clone()),
            auth_headers("tok_spam_m"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(3)),
            State(state.clone()),
            auth_headers("tok_spam_m"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2回目の参加・脱退（60秒以内）: 操作自体は 200 OK だが、WS通知・永続通知・行動ログは抑止される
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(4)),
            State(state.clone()),
            auth_headers("tok_spam_m"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(5)),
            State(state.clone()),
            auth_headers("tok_spam_m"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let mut join_ev_cnt = 0usize;
    let mut leave_ev_cnt = 0usize;
    while let Ok(frame) = rx_l.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            match ev["type"].as_str() {
                Some("faction_member_joined") => join_ev_cnt += 1,
                Some("faction_member_left") => leave_ev_cnt += 1,
                _ => {}
            }
        }
    }
    assert_eq!(join_ev_cnt, 1, "参加WS通知は1回のみ届くべきです");
    assert_eq!(leave_ev_cnt, 1, "脱退WS通知は1回のみ届くべきです");

    let (notifs, _) = crate::db::list_user_notifications(&state.pool, 1, leader, 50)
        .await
        .unwrap();
    let join_notif_cnt = notifs.iter().filter(|n| n.title == "メンバー参加").count();
    let leave_notif_cnt = notifs.iter().filter(|n| n.title == "メンバー脱退").count();
    assert_eq!(join_notif_cnt, 1, "参加永続通知は1回のみ保存されるべきです");
    assert_eq!(leave_notif_cnt, 1, "脱退永続通知は1回のみ保存されるべきです");

    let join_log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND user_id = ? AND faction_id = ? AND summary LIKE '%に参加した'",
    )
    .bind(member)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let leave_log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND user_id = ? AND faction_id = ? AND summary LIKE '%から脱退した'",
    )
    .bind(member)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(join_log_cnt, 1);
    assert_eq!(leave_log_cnt, 1);
}

#[tokio::test]
async fn rename_faction_allows_only_leader_logs_publicly_and_enforces_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader_uid = insert_test_user(&state.pool, "rn_leader", "tok_rn_leader").await;
    let vice_uid = insert_test_user(&state.pool, "rn_vice", "tok_rn_vice").await;
    let member_uid = insert_test_user(&state.pool, "rn_member", "tok_rn_member").await;
    let other_uid = insert_test_user(&state.pool, "rn_other", "tok_rn_other").await;
    let addr: SocketAddr = "127.0.0.1:12399".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rn_leader"),
            Json(CreateFactionPayload {
                name: "旧名勢力".into(),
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
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧名勢力'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 1, ?), (?, ?, 0, ?)",
    )
    .bind(fid)
    .bind(vice_uid)
    .bind(&now)
    .bind(fid)
    .bind(member_uid)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id = ? WHERE id IN (?, ?)")
        .bind(fid)
        .bind(vice_uid)
        .bind(member_uid)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 副主・一般メンバー・他ユーザー（無所属）は 403 Forbidden
    for tok in ["tok_rn_vice", "tok_rn_member", "tok_rn_other"] {
        let res = rename_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(tok),
            Path(fid),
            Json(RenameFactionPayload {
                name: "不正変更".into(),
                expected_name: Some("旧名勢力".into()),
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    // 2) 同名送信（no-op）は changed=false、ログ・クールダウン・WS 配信なし
    let noop_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: " 旧名勢力 ".into(),
            expected_name: Some("旧名勢力".into()),
        }),
    )
    .await;
    assert_eq!(noop_res.status(), StatusCode::OK);
    let noop_bytes = axum::body::to_bytes(noop_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let noop_json: serde_json::Value = serde_json::from_slice(&noop_bytes).unwrap();
    assert_eq!(noop_json["changed"], false);
    assert_eq!(noop_json["name"], "旧名勢力");
    assert!(bcast_rx.try_recv().is_err());
    assert!(!state.faction_rename_cooldown.contains_key(&fid));

    // 3) 勢力主による正常変更: DB/履歴/全体公開ログ/WS 配信
    let ok_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: " 新名勢力 ".into(),
            expected_name: Some("旧名勢力".into()),
        }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);
    let ok_bytes = axum::body::to_bytes(ok_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_bytes).unwrap();
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["changed"], true);
    assert_eq!(ok_json["name"], "新名勢力");

    let db_name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(db_name, "新名勢力");

    let hist_name: String = sqlx::query_scalar(
        "SELECT name FROM faction_history WHERE season_id = 1 AND faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(hist_name, "新名勢力");

    let log_row = sqlx::query(
        "SELECT user_id, username, faction_id, category, summary, visibility FROM player_logs WHERE faction_id = ? AND summary LIKE '勢力名を%'",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_row.get::<i64, _>("user_id"), leader_uid);
    assert_eq!(log_row.get::<String, _>("username"), "rn_leader");
    assert_eq!(log_row.get::<String, _>("category"), "faction");
    assert_eq!(
        log_row.get::<String, _>("summary"),
        "勢力名を「旧名勢力」から「新名勢力」へ変更した"
    );
    assert_eq!(log_row.get::<i64, _>("visibility"), LOG_VISIBILITY_PUBLIC);

    let frame = bcast_rx.try_recv().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "faction_updated");
    assert_eq!(ev["faction_id"], fid);
    assert_eq!(ev["name"], "新名勢力");
    assert_eq!(ev["old_name"], "旧名勢力");
    assert_eq!(ev["renamed_by_leader"], true);
    assert_eq!(ev["actor_user_id"], leader_uid);

    // 4) クールダウン中は 429 Too Many Requests、クリア後は再変更可
    let cd_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "再変更勢力".into(),
            expected_name: Some("新名勢力".into()),
        }),
    )
    .await;
    assert_eq!(cd_res.status(), StatusCode::TOO_MANY_REQUESTS);

    state.faction_rename_cooldown.clear();
    // 編集開始時の旧名が不足している場合は 409 で拒否し、クールダウンも消費しない
    let missing_expected = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "再変更勢力".into(),
            expected_name: None,
        }),
    )
    .await;
    assert_eq!(missing_expected.status(), StatusCode::CONFLICT);
    assert!(!state.faction_rename_cooldown.contains_key(&fid));

    // 他者（管理者など）が先に別名へ改名した後、旧名指定の送信は 409 で拒否され最新名が返る
    sqlx::query("UPDATE factions SET name = ? WHERE id = ?")
        .bind("管理者確定名")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let stale_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "再変更勢力".into(),
            expected_name: Some("新名勢力".into()),
        }),
    )
    .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);
    let stale_bytes = axum::body::to_bytes(stale_res.into_body(), usize::MAX)
        .await
        .unwrap();
    let stale_json: serde_json::Value = serde_json::from_slice(&stale_bytes).unwrap();
    assert_eq!(stale_json["code"], "entity_target_mismatch");
    assert_eq!(stale_json["current_name"], "管理者確定名");
    let kept_name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(kept_name, "管理者確定名");
    assert!(!state.faction_rename_cooldown.contains_key(&fid));

    // 最新名を確認し直して再送信すれば成功する
    let after_cd_res = rename_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rn_leader"),
        Path(fid),
        Json(RenameFactionPayload {
            name: "再変更勢力".into(),
            expected_name: Some("管理者確定名".into()),
        }),
    )
    .await;
    assert_eq!(after_cd_res.status(), StatusCode::OK);
    let _ = other_uid;
}

#[tokio::test]
async fn ap_category_logs_are_visible_only_in_admin_audit_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "ap_audit_u1", "tok_ap_audit_u1").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_audit_u1"),
        Json(CreateFactionPayload {
            name: "監査検証国".into(),
            color_id: 3,
            x: Some(99),
            y: Some(3),
            expected_ap_cost: None,
        }),
    )
    .await;

    state.cache_admin_session(
        "adm_ap_audit_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ap_audit_tok"));

    let (tx_u, mut rx_u) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u1, "tok_ap_audit_u1".to_string(), tx_u);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 個別 AP 変更: 対象ユーザーに ap_granted は届くが、public_log_updated はブロードキャストされない
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(u1),
                amount: 15,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev_ap: serde_json::Value =
        serde_json::from_slice(&rx_u.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev_ap["type"], "ap_granted");
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                assert_ne!(
                    ev["type"], "public_log_updated",
                    "ap ログのみの個別変更では public_log_updated を配信しないべきです"
                );
            }
        }
    }

    // 2) 全体 AP 設定 + 終盤 AP ブースト発動（system）を記録
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: None,
                amount: 50,
                mode: Some("set".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let boost_summary = state.current_ap_config().endgame_boost_log_summary();
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 0, "システム", 0, "system", &boost_summary),
    )
    .await;

    let parse_json = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    let stored: Vec<i64> = sqlx::query_scalar("SELECT visibility FROM player_logs WHERE category = 'ap'")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(stored, vec![LOG_VISIBILITY_ADMIN_ONLY; 2]);
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(fid > 0);
    crate::db::insert_player_log(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "管理者", fid, "ap", "旧形式のAP操作"),
    )
    .await
    .unwrap();
    crate::db::insert_player_log(
        &state.pool,
        crate::db::PlayerLogInput::new(1, 0, "管理者", fid, "system", "管理者限定の操作")
            .with_visibility(LOG_VISIBILITY_ADMIN_ONLY),
    )
    .await
    .unwrap();

    // 3) プレイヤー API では category=ap は 400、かつ all/mine/faction/q いずれでも ap ログが返らない
    let ap_cat_resp = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_audit_u1"),
        axum::extract::Query(LogsQuery {
            category: Some("ap".into()),
            limit: Some(50),
            before_id: None,
            after_id: None,
            scope: None,
            faction_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(ap_cat_resp.status(), StatusCode::BAD_REQUEST);

    for (scope, q) in [
        (None, None),
        (Some("mine".to_string()), None),
        (Some("faction".to_string()), None),
        (None, Some("管理者".to_string())),
    ] {
        let p_json = parse_json(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_ap_audit_u1"),
                axum::extract::Query(LogsQuery {
                    category: None,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope,
                    faction_id: None,
                    q,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        let p_logs = p_json["logs"].as_array().unwrap();
        assert!(
            !p_logs.iter().any(|v| v["category"] == "ap"),
            "プレイヤー側ログAPIには category=ap が含まれないべきです"
        );
    }

    // 終盤 AP ブースト発動ログは category=None / category=system の両方で取得できる
    for cat in [None, Some("system".to_string())] {
        let sys_json = parse_json(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                HeaderMap::new(),
                axum::extract::Query(LogsQuery {
                    category: cat,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope: None,
                    faction_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        let sys_logs = sys_json["logs"].as_array().unwrap();
        assert!(
            sys_logs
                .iter()
                .any(|v| v["category"] == "system" && v["summary"] == boost_summary),
            "終盤 AP ブースト発動ログはシステムカテゴリとしてプレイヤー側で取得できるべきです"
        );
    }

    // 4) 管理者監査ログ API では category=all と category=ap の両方で個別・全体 AP 変更ログが取得できる
    for cat in [None, Some("ap".to_string())] {
        let a_json = parse_json(
            admin_get_logs(
                ConnectInfo(addr),
                State(state.clone()),
                adm_headers.clone(),
                axum::extract::Query(AdminLogsQuery {
                    category: cat,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    faction_id: None,
                    visibility: None,
                    season_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        let a_logs = a_json["logs"].as_array().unwrap();
        assert!(a_logs.iter().any(|v| v["summary"] == "旧形式のAP操作"));
        assert!(a_logs.iter().filter(|v| v["category"] == "ap")
            .all(|v| v["visibility"] == LOG_VISIBILITY_ADMIN_ONLY));
        assert!(
            a_logs
                .iter()
                .any(|v| v["category"] == "ap" && v["summary"].as_str().unwrap().contains("管理者により AP が +15 変更された")),
            "管理者監査ログでは個別 AP 変更ログが取得できるべきです"
        );
        assert!(
            a_logs
                .iter()
                .any(|v| v["category"] == "ap" && v["summary"].as_str().unwrap().contains("全プレイヤーの AP を 50 AP に設定した")),
            "管理者監査ログでは全体 AP 設定ログが取得できるべきです"
        );
    }

    // 旧形式と新形式を同じ管理者限定ログとして扱い、複数の条件に該当しても重複させない。
    for (season, category, faction, count) in [
        (None, "all", None, 4),
        (Some(0), "all", None, 4),
        (Some(0), "ap", None, 3),
        (Some(1), "all", Some(fid), 3),
        (Some(0), "ap", Some(fid), 2),
    ] {
        let query = AdminLogsQuery {
            visibility: Some("admin".into()),
            category: Some(category.into()),
            season_id: season,
            faction_id: faction,
            limit: Some(50),
            before_id: None,
            after_id: None,
            q: None,
            order: Some("asc".into()),
        };
        let response = admin_get_logs(
            ConnectInfo(addr), State(state.clone()), adm_headers.clone(), axum::extract::Query(query),
        ).await;
        assert_eq!(response.status(), StatusCode::OK);
        let page = parse_json(response).await;
        let rows = page["logs"].as_array().unwrap();
        assert_eq!(rows.len(), count);
        assert!(rows.iter().all(|row| row["visibility"] == LOG_VISIBILITY_ADMIN_ONLY));
        assert!(rows.iter().any(|row| row["summary"] == "旧形式のAP操作"));
        assert!(rows.windows(2).all(|pair| pair[0]["id"].as_i64() < pair[1]["id"].as_i64()));
    }

    // 新旧ログがページをまたいでも重複や欠落がない。
    let mut cursor = None;
    let mut ids = Vec::new();
    for has_more in [true, false] {
        let query = AdminLogsQuery {
            visibility: Some("admin".into()),
            category: None,
            season_id: Some(0),
            faction_id: None,
            limit: Some(2),
            before_id: cursor,
            after_id: None,
            q: None,
            order: None,
        };
        let response = admin_get_logs(
            ConnectInfo(addr), State(state.clone()), adm_headers.clone(), axum::extract::Query(query),
        ).await;
        let page = parse_json(response).await;
        assert_eq!(page["has_more"], has_more);
        cursor = page["next_before_id"].as_i64();
        ids.extend(page["logs"].as_array().unwrap().iter().map(|row| row["id"].as_i64().unwrap()));
    }
    assert_eq!(ids.len(), 4);
    assert!(ids.windows(2).all(|pair| pair[0] > pair[1]));

    // 5) 管理者監査ログ API で visibility=public を指定した場合、ap ログ（監査専用）は除外され全体公開ログのみ返る
    for cat in [None, Some("ap".to_string())] {
        let pub_json = parse_json(
            admin_get_logs(
                ConnectInfo(addr),
                State(state.clone()),
                adm_headers.clone(),
                axum::extract::Query(AdminLogsQuery {
                    category: cat.clone(),
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    faction_id: None,
                    visibility: Some("public".into()),
                    season_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        let pub_logs = pub_json["logs"].as_array().unwrap();
        assert!(
            !pub_logs.iter().any(|v| v["category"] == "ap"),
            "visibility=public では監査専用の ap ログが返らないべきです"
        );
        if cat.is_none() {
            assert!(
                pub_logs
                    .iter()
                    .any(|v| v["category"] == "system" && v["summary"] == boost_summary),
                "visibility=public かつ category=None では全体公開の system ログが返るべきです"
            );
        }
    }
}

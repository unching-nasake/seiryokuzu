use super::*;

#[tokio::test]
async fn admin_rename_and_delete_faction_emit_notification_fields() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "leader_ad", "tok_leader_ad").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_leader_ad"),
            Json(CreateFactionPayload { name: "旧勢力名".into(), color_id: 4, x: Some(99), y: Some(4), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力名'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_rnd_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_rnd_tok"));
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 別名へ改名 -> renamed_by_admin: true, old_name, name が含まれる
    let cur_gen = state.current_entity_generation().await.unwrap();
    let cur_season = state.current_season_id();
    assert_eq!(
        admin_rename_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Path(fid),
            Json(AdminRenameFactionPayload {
                name: "新勢力名".into(),
                expected_season_id: Some(cur_season),
                entity_generation: cur_gen.clone(),
                expected_name: Some("旧勢力名".into()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_ren = bcast_rx.try_recv().unwrap();
    let ev_ren: serde_json::Value = serde_json::from_slice(&f_ren[1..]).unwrap();
    assert_eq!(ev_ren["type"], "faction_updated");
    assert_eq!(ev_ren["faction_id"], fid);
    assert_eq!(ev_ren["name"], "新勢力名");
    assert_eq!(ev_ren["renamed_by_admin"], true);
    assert_eq!(ev_ren["old_name"], "旧勢力名");

    // 2) 同名で再適用 -> renamed_by_admin: false
    assert_eq!(
        admin_rename_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Path(fid),
            Json(AdminRenameFactionPayload {
                name: "新勢力名".into(),
                expected_season_id: Some(cur_season),
                entity_generation: cur_gen,
                expected_name: Some("新勢力名".into()),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_same = bcast_rx.try_recv().unwrap();
    let ev_same: serde_json::Value = serde_json::from_slice(&f_same[1..]).unwrap();
    assert_eq!(ev_same["renamed_by_admin"], false);

    // 3) 勢力削除 -> faction_deleted に name が含まれる
    let del_payload = delete_faction_payload(&state, fid).await;
    assert_eq!(
        admin_delete_faction(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(fid),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let f_del = bcast_rx.try_recv().unwrap();
    let ev_del: serde_json::Value = serde_json::from_slice(&f_del[1..]).unwrap();
    assert_eq!(ev_del["type"], "faction_deleted");
    assert_eq!(ev_del["faction_id"], fid);
    assert_eq!(ev_del["name"], "新勢力名");
}

#[tokio::test]
async fn admin_delete_user_notifies_deleted_user_and_faction_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "del_l", "tok_del_l").await;
    let member = insert_test_user(&state.pool, "del_m", "tok_del_m").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_del_l"),
        Json(CreateFactionPayload { name: "削除通知国".into(), color_id: 12, x: Some(99), y: Some(12), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '削除通知国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_del_m"),
        Path(fid),
    )
    .await;

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(8);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(leader, "tok_del_l".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_del_m".to_string(), tx_m);

    state.cache_admin_session(
        "adm_del_u".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_u"));

    let del_payload = delete_user_payload(&state, member).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(member),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let f_self = rx_m.try_recv().expect("削除本人へ再同期イベントが届くべきです");
    let ev_self: serde_json::Value = serde_json::from_slice(&f_self[1..]).unwrap();
    assert_eq!(ev_self["type"], "metadata_resync_required");

    let f_leader = rx_l.try_recv().expect("残存メンバーへ脱退通知が届くべきです");
    let ev_leader: serde_json::Value = serde_json::from_slice(&f_leader[1..]).unwrap();
    assert_eq!(ev_leader["type"], "faction_member_left");
    assert_eq!(ev_leader["faction_id"], fid);
    assert_eq!(ev_leader["faction_name"], "削除通知国");
    assert_eq!(ev_leader["user_id"], member);
    assert_eq!(ev_leader["username"], "del_m");
    let (notices, _) = crate::db::list_user_notifications(&state.pool, 1, leader, 30).await.unwrap();
    let departures: Vec<_> = notices.iter().filter(|n| n.title == "メンバー脱退").collect();
    assert_eq!(departures.len(), 1);
    assert_eq!(departures[0].message, "del_m が勢力「削除通知国」から脱退しました");
    assert!(!departures[0].read);
    let (removed, _) = crate::db::list_user_notifications(&state.pool, 1, member, 30).await.unwrap();
    assert!(removed.is_empty());
}

#[tokio::test]
async fn admin_delete_and_recolor_faction_persist_chunks_in_same_tx() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 12,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx = board.idx(15, 15);
    board.cells[idx].faction_id = 1;
    board.cells[idx].color_id = 5;
    board.cells[idx].layers = 1;
    board.cells[idx].set_core(true);
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader_uid = insert_test_user(&state.pool, "del_leader", "tok_dl").await;
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, ?, 1, 1, 1, ?)")
        .bind(leader_uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(leader_uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(leader_uid)
        .execute(&state.pool)
        .await
        .unwrap();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_c2"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    // 1. 色変更直後に DB の chunks へ即反映されていること
    let color_resp = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dl"),
        Path(1),
        Json(FactionSettingsPayload {
            expected_join_policy: None,
            allow_auto_paint: Some(true),
            allow_member_declare_war: None,
            allow_member_recolor: None,
            join_policy: None,
            color_id: Some(12),
        }),
    )
    .await;
    assert_eq!(color_resp.status(), StatusCode::OK);
    assert!(state.board.read().dirty_chunk_ids().is_empty());
    let (reloaded1, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded1.cells[reloaded1.idx(15, 15)].color_id, 12);

    // 2. 勢力削除直後に DB の chunks が無所属に戻っており、各クールダウンもクリアされること
    state
        .faction_color_cooldown
        .insert(1, std::time::Instant::now());
    state
        .core_attack_alert_cooldown
        .insert((1, 2), std::time::Instant::now());
    state
        .core_attack_alert_cooldown
        .insert((2, 1), std::time::Instant::now());
    state
        .recolor_log_cooldown
        .insert((leader_uid, 1), std::time::Instant::now());

    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_c2"));
    let del_payload = delete_faction_payload(&state, 1).await;
    let del_resp = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(1),
        del_payload,
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(state.board.read().dirty_chunk_ids().is_empty());
    assert!(!state.faction_color_cooldown.contains_key(&1));
    assert!(!state.core_attack_alert_cooldown.contains_key(&(1, 2)));
    assert!(!state.core_attack_alert_cooldown.contains_key(&(2, 1)));
    assert!(!state.recolor_log_cooldown.contains_key(&(leader_uid, 1)));
    let (reloaded2, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded2.cells[reloaded2.idx(15, 15)].faction_id, 0);
}

#[tokio::test]
async fn admin_delete_faction_sends_metadata_resync_to_pending_applicants() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let now_str = Utc::now().to_rfc3339();

    let leader_uid: i64 = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('adm_del_leader', 'h', 10, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let applicant_uid: i64 = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('adm_del_applicant', 'h', 10, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '削除対象勢力', 5, ?, ?)",
    )
    .bind(leader_uid)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(leader_uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (1, ?, ?)")
        .bind(applicant_uid)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(applicant_uid, "tok_adm_del_app".to_string(), tx_app);
    state.cache_admin_session(
        "adm_del_fac_app".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_fac_app"));

    let del_payload = delete_faction_payload(&state, 1).await;
    let del_resp = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(1),
        del_payload,
    )
    .await;
    assert_eq!(del_resp.status(), StatusCode::OK);

    let mut got_resync = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "metadata_resync_required" {
                got_resync = true;
            }
        }
    }
    assert!(
        got_resync,
        "管理者による勢力削除時にも加入申請中ユーザーへ metadata_resync_required が届くべきです"
    );
}

#[tokio::test]
async fn admin_delete_user_leader_transfers_to_vice_leader_first() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "del_v_leader", "tok_dvl_l").await;
    let member = insert_test_user(&state.pool, "del_v_member", "tok_dvl_m").await;
    let vice = insert_test_user(&state.pool, "del_v_vice", "tok_dvl_v").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_l"),
        Json(CreateFactionPayload {
            name: "副主継承国".into(),
            color_id: 4,
            x: Some(99),
            y: Some(4),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '副主継承国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_m"),
        Path(fid),
    )
    .await;
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dvl_v"),
        Path(fid),
    )
    .await;
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-01T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(member)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1, joined_at = '2026-01-02T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(vice)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_l, mut rx_l) = tokio::sync::mpsc::channel(8);
    let (tx_m, mut rx_m) = tokio::sync::mpsc::channel(8);
    let (tx_v, mut rx_v) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(leader, "tok_dvl_l".to_string(), tx_l);
    state.register_ws_user_sender(member, "tok_dvl_m".to_string(), tx_m);
    state.register_ws_user_sender(vice, "tok_dvl_v".to_string(), tx_v);

    state.cache_admin_session(
        "adm_del_leader_v".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_leader_v"));

    let del_payload = delete_user_payload(&state, leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["new_leader_user_id"], vice);
    assert_eq!(json["new_leader_username"], "del_v_vice");

    // DB 上で副主が新勢力主に昇格し、権限が整理されていること
    let cur_leader: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cur_leader, vice);

    let is_vice: i64 = sqlx::query_scalar(
        "SELECT is_vice_leader FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(vice)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(is_vice, 0);

    // 削除ユーザーは users から消えていること
    let deleted_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(deleted_cnt, 0);

    // 削除本人へ metadata_resync_required が届くこと
    let f_self = rx_l.try_recv().expect("削除本人へ再同期イベントが届くべきです");
    let ev_self: serde_json::Value = serde_json::from_slice(&f_self[1..]).unwrap();
    assert_eq!(ev_self["type"], "metadata_resync_required");

    // 残存メンバーへ faction_member_left と faction_leader_transferred が届くこと
    for (rx, label) in [(&mut rx_v, "副主"), (&mut rx_m, "一般メンバー")] {
        let mut got_left = false;
        let mut got_transfer = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if ev["type"] == "faction_member_left" && ev["user_id"] == leader {
                    got_left = true;
                }
                if ev["type"] == "faction_leader_transferred"
                    && ev["faction_id"] == fid
                    && ev["new_leader_user_id"] == vice
                {
                    got_transfer = true;
                }
            }
        }
        assert!(got_left, "{}へ faction_member_left が届くべきです", label);
        assert!(got_transfer, "{}へ faction_leader_transferred が届くべきです", label);
    }

    // 永続通知・行動ログの確認
    let (vice_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, vice, 20)
        .await
        .unwrap();
    assert!(vice_notifs.iter().any(|n| n.title == "勢力主就任"));
    let (member_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, member, 20)
        .await
        .unwrap();
    assert!(member_notifs.iter().any(|n| n.title == "勢力主交代"));
    for notices in [&vice_notifs, &member_notifs] {
        assert_eq!(notices.iter().filter(|n| n.title == "メンバー脱退"
            && n.message == "del_v_leader が勢力「副主継承国」から脱退しました" && !n.read).count(), 1);
    }

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "ユーザー「del_v_leader」削除（所属:「副主継承国」）"));
    assert!(summaries.iter().any(|s| s == "「副主継承国」新リーダー就任"));
}

#[tokio::test]
async fn admin_delete_user_leader_transfers_to_oldest_member_when_no_vice() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "del_o_leader", "tok_dol_l").await;
    let newer = insert_test_user(&state.pool, "del_o_newer", "tok_dol_n").await;
    let oldest = insert_test_user(&state.pool, "del_o_oldest", "tok_dol_o").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_l"),
        Json(CreateFactionPayload {
            name: "参加順継承国".into(),
            color_id: 5,
            x: Some(99),
            y: Some(5),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '参加順継承国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_n"),
        Path(fid),
    )
    .await;
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dol_o"),
        Path(fid),
    )
    .await;
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-05T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(newer)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET joined_at = '2026-01-01T00:00:00Z' WHERE faction_id = ? AND user_id = ?")
        .bind(fid)
        .bind(oldest)
        .execute(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session(
        "adm_del_leader_o".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_leader_o"));

    let del_payload = delete_user_payload(&state, leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["new_leader_user_id"], oldest);
    assert_eq!(json["new_leader_username"], "del_o_oldest");

    let cur_leader: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cur_leader, oldest);
}

#[tokio::test]
async fn admin_delete_user_solo_leader_dissolves_faction_and_clears_board() {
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
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let solo_leader = insert_test_user(&state.pool, "del_solo_l", "tok_dsl_l").await;
    let _other_leader = insert_test_user(&state.pool, "del_solo_other", "tok_dsl_o").await;
    let applicant = insert_test_user(&state.pool, "del_solo_app", "tok_dsl_a").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dsl_l"),
        Json(CreateFactionPayload {
            name: "ソロ解散国".into(),
            color_id: 6,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'ソロ解散国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dsl_o"),
        Json(CreateFactionPayload {
            name: "対戦相手国".into(),
            color_id: 7,
            x: Some(50),
            y: Some(50),
            expected_ap_cost: None,
        }),
    )
    .await;
    let other_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '対戦相手国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 領土・旧中核参照を追加設定
    {
        let mut b = state.board.write();
        let idx_norm = b.idx(11, 10);
        b.cells[idx_norm].faction_id = fid as u16;
        b.cells[idx_norm].color_id = 6;
        b.cells[idx_norm].layers = 2;

        let idx_old = b.idx(51, 50);
        b.cells[idx_old].faction_id = other_fid as u16;
        b.cells[idx_old].color_id = 7;
        b.cells[idx_old].layers = 1;
        b.cells[idx_old].old_core_faction = fid as u16;
        b.cells[idx_old].set_old_core_ttl(5);
    }

    // 戦争レコードと自勢力宛参加申請を作成
    let now_str = crate::db::now_rfc3339();
    let (wa, wb) = crate::db::war_pair(fid as u16, other_fid as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(wa)
        .bind(wb)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(fid)
        .bind(applicant)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_app, mut rx_app) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(applicant, "tok_dsl_a".to_string(), tx_app);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    state.cache_admin_session(
        "adm_del_solo".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_del_solo"));

    let del_payload = delete_user_payload(&state, solo_leader).await;
    let resp = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(solo_leader),
        del_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["dissolved_faction_id"], fid);
    assert_eq!(json["dissolved_faction_name"], "ソロ解散国");
    assert_eq!(json["cleared_cells"], 3);

    // 勢力・外交・ユーザーが削除され、faction_history は保持されること
    let f_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f_cnt, 0);
    let hist_name: String = sqlx::query_scalar(
        "SELECT name FROM faction_history WHERE season_id = 1 AND faction_id = ?",
    )
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(hist_name, "ソロ解散国");
    let war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1 AND (faction_a = ? OR faction_b = ?)",
    )
    .bind(fid)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_cnt, 0);
    let u_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(solo_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u_cnt, 0);

    // 盤面セル・旧中核参照がクリアされていること
    {
        let b = state.board.read();
        let c0 = b.cells[b.idx(10, 10)];
        assert_eq!(c0.faction_id, 0);
        assert_eq!(c0.layers, 0);
        assert!(!c0.is_core());
        let c1 = b.cells[b.idx(11, 10)];
        assert_eq!(c1.faction_id, 0);
        let c_old = b.cells[b.idx(51, 50)];
        assert_eq!(c_old.faction_id, other_fid as u16);
        assert_eq!(c_old.old_core_faction, 0);
        assert_eq!(c_old.old_core_ttl(), 0);
    }

    // チャンクも DB に永続化されていること
    let (reloaded, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(reloaded.cells[reloaded.idx(10, 10)].faction_id, 0);
    assert_eq!(reloaded.cells[reloaded.idx(11, 10)].faction_id, 0);
    assert_eq!(reloaded.cells[reloaded.idx(51, 50)].old_core_faction, 0);

    // 申請者へ metadata_resync_required が届くこと
    let mut app_resync = false;
    while let Ok(frame) = rx_app.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "metadata_resync_required" {
                app_resync = true;
            }
        }
    }
    assert!(app_resync, "解散勢力への申請者に metadata_resync_required が届くべきです");

    // faction_deleted ブロードキャストが届くこと
    let mut got_deleted_bcast = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_deleted"
                && ev["faction_id"] == fid
                && ev["reason"] == "admin_deleted"
            {
                got_deleted_bcast = true;
            }
        }
    }
    assert!(got_deleted_bcast, "faction_deleted がブロードキャストされるべきです");
}

#[tokio::test]
async fn admin_merge_user_transfers_password_preserves_target_state_and_revokes_sessions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let old_pw = "old_secret_123";
    let new_pw = "new_secret_456";
    let old_hash = crate::auth::hash_password(old_pw).unwrap();
    let new_hash = crate::auth::hash_password(new_pw).unwrap();
    let now_str = crate::db::now_rfc3339();
    let exp_dt = Utc::now() + chrono::Duration::hours(24);
    let exp_unix = exp_dt.timestamp();

    let target_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES ('orig_alice', ?, 77, 0, 1, 75, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let source_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('recreated_alice', ?, 100, 0, ?)",
    )
    .bind(&new_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    sqlx::query(
        "INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, ?, ?), (?, ?, ?, ?)",
    )
    .bind(hash_session_token("tok_m_target"))
    .bind(target_uid)
    .bind(exp_unix)
    .bind(&now_str)
    .bind(hash_session_token("tok_m_source"))
    .bind(source_uid)
    .bind(exp_unix)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session("tok_m_target".into(), target_uid, exp_unix);
    state.cache_user_session("tok_m_source".into(), source_uid, exp_unix);

    let create_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m_target"),
        Json(CreateFactionPayload {
            name: "引き継ぎ検証国".into(),
            color_id: 3,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(target_uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(fid > 0);

    // target の盤面塗り記録・AP・Push 購読を準備
    {
        let mut b = state.board.write();
        let idx = b.idx(20, 20);
        b.cells[idx].faction_id = fid as u16;
        b.cells[idx].color_id = 3;
        b.cells[idx].layers = 2;
        b.set_painter_in_place(20, 20, target_uid as u32);
    }
    sqlx::query("UPDATE users SET ap = 64 WHERE id = ?")
        .bind(target_uid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at) VALUES (?, 'https://push.example/old', 'p', 'a', ?, ?)",
    )
    .bind(target_uid)
    .bind(&now_str)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_t, mut rx_t) = tokio::sync::mpsc::channel(8);
    let (tx_s, mut rx_s) = tokio::sync::mpsc::channel(8);
    let h_t = state.register_ws_user_sender_tracked(
        target_uid,
        "tok_m_target".into(),
        exp_unix,
        tx_t,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );
    let h_s = state.register_ws_user_sender_tracked(
        source_uid,
        "tok_m_source".into(),
        exp_unix,
        tx_s,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );

    state.cache_admin_session(
        "adm_merge_ok".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_ok"));

    let merge_payload = merge_user_payload(&state, target_uid, source_uid).await;
    let resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        merge_payload,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["target_user_id"], target_uid);
    assert_eq!(json["target_username"], "orig_alice");
    assert_eq!(json["source_user_id"], source_uid);
    assert_eq!(json["source_username"], "recreated_alice");

    // source が削除され、target の全状態が維持されていること
    let src_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id = ?")
        .bind(source_uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(src_cnt, 0);

    let (uname, ap, cur_fid, ap_en, ap_pct): (String, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT username, ap, faction_id, auto_paint_enabled, auto_paint_pct FROM users WHERE id = ?",
    )
    .bind(target_uid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(uname, "orig_alice");
    assert_eq!(ap, 64);
    assert_eq!(cur_fid, fid);
    assert_eq!(ap_en, 1);
    assert_eq!(ap_pct, 75);

    let leader_id: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(leader_id, target_uid);
    assert_eq!(state.board.read().painter_at(20, 20), target_uid as u32);

    // 両者の旧セッション・target の旧 Push 購読が削除され、WS が失効していること
    let sess_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE user_id IN (?, ?)")
            .bind(target_uid)
            .bind(source_uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(sess_cnt, 0);
    let push_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions WHERE user_id = ?")
            .bind(target_uid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(push_cnt, 0);
    assert!(h_t.revoked.load(std::sync::atomic::Ordering::Acquire));
    assert!(h_s.revoked.load(std::sync::atomic::Ordering::Acquire));
    assert!(rx_t.try_recv().is_ok());
    assert!(rx_s.try_recv().is_ok());
    assert!(state
        .resolve_active_user_session("tok_m_target")
        .await
        .is_none());
    assert!(state
        .resolve_active_user_session("tok_m_source")
        .await
        .is_none());

    // 旧パスワードではログインできず、元のユーザー名＋新パスワードでログインできること
    let old_login = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "orig_alice".into(),
            password: old_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);

    let new_login = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "orig_alice".into(),
            password: new_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(new_login.status(), StatusCode::OK);
    let login_bytes = axum::body::to_bytes(new_login.into_body(), usize::MAX)
        .await
        .unwrap();
    let login_json: serde_json::Value = serde_json::from_slice(&login_bytes).unwrap();
    assert_eq!(login_json["user"]["id"], target_uid);
    assert_eq!(login_json["user"]["username"], "orig_alice");
    assert_eq!(login_json["user"]["faction_id"], fid);
    let new_tok = sqlx::query_scalar::<_, String>(
        "SELECT token FROM sessions WHERE user_id = ? ORDER BY rowid DESC LIMIT 1",
    )
    .bind(target_uid)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 管理者監査ログには記録され、一般プレイヤーログ（本人含む）には表示されないこと
    let admin_logs_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("system".into()),
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("all".into()),
            season_id: None,
            q: Some("アカウント統合".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_logs_resp.status(), StatusCode::OK);
    let admin_logs_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_logs_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let admin_logs = admin_logs_json["logs"].as_array().unwrap();
    assert_eq!(admin_logs.len(), 1);
    assert_eq!(admin_logs[0]["visibility"], LOG_VISIBILITY_ADMIN_ONLY);
    assert!(admin_logs[0]["summary"]
        .as_str()
        .unwrap()
        .contains("recreated_alice"));

    // visibility=faction（「勢力限定のみ」）には管理者限定ログが混入しないこと
    let admin_faction_vis_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("system".into()),
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("faction".into()),
            season_id: None,
            q: Some("アカウント統合".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_faction_vis_resp.status(), StatusCode::OK);
    let admin_faction_vis_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_faction_vis_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(admin_faction_vis_json["logs"].as_array().unwrap().is_empty());

    // visibility=admin（「管理者限定のみ」）で引き継ぎ監査ログのみ取得できること
    let admin_only_vis_resp = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(50),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: Some("admin".into()),
            season_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(admin_only_vis_resp.status(), StatusCode::OK);
    let admin_only_vis_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(admin_only_vis_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let admin_only_logs = admin_only_vis_json["logs"].as_array().unwrap();
    assert_eq!(admin_only_logs.len(), 1);
    assert_eq!(admin_only_logs[0]["visibility"], LOG_VISIBILITY_ADMIN_ONLY);

    for scope in [None, Some("mine".to_string()), Some("faction".to_string())] {
        let player_logs_resp = get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(&new_tok),
            axum::extract::Query(LogsQuery {
                category: Some("system".into()),
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await;
        assert_eq!(player_logs_resp.status(), StatusCode::OK);
        let player_logs_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(player_logs_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            player_logs_json["logs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| !v["summary"].as_str().unwrap_or("").contains("引き継ぎ統合")),
            "管理者限定ログは一般プレイヤー向けAPIへ表示されないべきです"
        );
    }
}

#[tokio::test]
async fn admin_merge_user_rejects_invalid_and_affiliated_sources() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let target = insert_test_user(&state.pool, "rej_target", "tok_rt").await;
    let leader_src = insert_test_user(&state.pool, "rej_leader_src", "tok_rls").await;
    let member_src = insert_test_user(&state.pool, "rej_member_src", "tok_rms").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rls"),
        Json(CreateFactionPayload {
            name: "拒否検証国".into(),
            color_id: 5,
            x: Some(40),
            y: Some(40),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_src)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rms"),
        Path(fid),
    )
    .await;

    // 1) 未認証
    let unauth_payload = merge_user_payload(&state, target, member_src).await;
    let unauth = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        unauth_payload,
    )
    .await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    state.cache_admin_session(
        "adm_merge_rej".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_rej"));

    // 2) 無効ID・同一ID
    for (t, s) in [(0, member_src), (target, -1), (target, target)] {
        let bad_payload = merge_user_payload(&state, t, s).await;
        let bad = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            bad_payload,
        )
        .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    }

    // 3) 不在ユーザー
    for (t, s) in [(999999, member_src), (target, 999999)] {
        let nf_payload = merge_user_payload(&state, t, s).await;
        let nf = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            nf_payload,
        )
        .await;
        assert_eq!(nf.status(), StatusCode::NOT_FOUND);
    }

    // 4) source が勢力メンバー / 勢力主
    for aff_src in [member_src, leader_src] {
        let conf_payload = merge_user_payload(&state, target, aff_src).await;
        let conf = admin_merge_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            conf_payload,
        )
        .await;
        assert_eq!(conf.status(), StatusCode::CONFLICT);
    }

    // target の password_hash と両所属ユーザーが残存していること
    let t_hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(target)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(t_hash, "h");
    let remain_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE id IN (?, ?)")
            .bind(member_src)
            .bind(leader_src)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remain_cnt, 2);
}

#[tokio::test]
async fn admin_merge_user_resets_login_rate_limit_for_target_username() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let old_hash = crate::auth::hash_password("old_pw_1234").unwrap();
    let new_pw = "new_pw_5678";
    let new_hash = crate::auth::hash_password(new_pw).unwrap();
    let now_str = crate::db::now_rfc3339();

    let target_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('Orig_Alice_RL', ?, 50, 0, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let source_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('New_Alice_RL', ?, 100, 0, ?)",
    )
    .bind(&new_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let _other_uid = sqlx::query(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('Other_Bob_RL', ?, 50, 0, ?)",
    )
    .bind(&old_hash)
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    // 引き継ぎ先（大文字混在）、別ユーザー、および末尾が一致する別名のログイン試行制限を枯渇させる
    for _ in 0..10 {
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|orig_alice_rl"));
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|other_bob_rl"));
        assert!(state.login_account_limiter.check_and_consume("127.0.0.1|prefix|orig_alice_rl"));
    }
    for _ in 0..20 {
        assert!(state.login_username_limiter.check_and_consume("orig_alice_rl"));
        assert!(state.login_username_limiter.check_and_consume("other_bob_rl"));
    }

    let limited_before = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Orig_Alice_RL".into(),
            password: "wrong".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(limited_before.status(), StatusCode::TOO_MANY_REQUESTS);

    state.cache_admin_session(
        "adm_merge_rl".into(),
        "admin".into(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_merge_rl"));

    let merge_payload = merge_user_payload(&state, target_uid, source_uid).await;
    let merge_resp = admin_merge_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        merge_payload,
    )
    .await;
    assert_eq!(merge_resp.status(), StatusCode::OK);

    // 引き継ぎ直後に新パスワードで即時ログインできること
    let ok_after = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Orig_Alice_RL".into(),
            password: new_pw.into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(ok_after.status(), StatusCode::OK);

    // 他ユーザー名のログイン試行制限は維持されること
    let other_still_limited = login(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        Json(AuthPayload {
            username: "Other_Bob_RL".into(),
            password: "old_pw_1234".into(),
            invite_code: None,
            turnstile_token: None,
        }),
    )
    .await;
    assert_eq!(other_still_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        !state
            .login_account_limiter
            .check_and_consume("127.0.0.1|prefix|orig_alice_rl"),
        "似た末尾を持つ別名の試行制限枠は引き継ぎで解除されてはいけない"
    );
}

#[tokio::test]
async fn admin_delete_and_merge_reject_stale_entity_generation_across_regenerate_and_restart() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool.clone(), board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let u1 = insert_test_user(&state.pool, "old_alice", "tok_oa").await;
    let u2 = insert_test_user(&state.pool, "old_bob", "tok_ob").await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_oa"),
        Json(CreateFactionPayload {
            name: "旧勢力".into(),
            color_id: 2,
            x: Some(20),
            y: Some(20),
            expected_ap_cost: None,
        }),
    )
    .await;
    let old_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state
        .cache_admin_session("adm_gen_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_gen_tok"));

    // 一覧 API から取得した世代・勢力一覧を確認
    let list_resp = admin_debug_list_accounts(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let stale_gen = list_json["entity_generation"].as_str().unwrap().to_string();
    assert!(!stale_gen.is_empty());
    assert_eq!(list_json["factions"].as_array().unwrap().len(), 1);

    // 同一世代でも対象名不一致なら 409 で拒否されること
    let wrong_name_del = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(old_fid),
        Some(Json(AdminDeleteFactionPayload {
            entity_generation: stale_gen.clone(),
            expected_name: "別の勢力名".into(),
        })),
    )
    .await;
    assert_eq!(wrong_name_del.status(), StatusCode::CONFLICT);

    // マップ再生成を実行し、ID が再採番される状態を作る
    state
        .regenerate_map(MapGenParams::default_with_seed(2))
        .await
        .unwrap();

    // 再起動を模擬（新しい AppState を同じ DB 上に構築すると map_generation は 0 に戻るが、
    // boot_nonce と DB 永続の entity_generation により旧世代は識別される）
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let restarted = Arc::new(AppState::new(
        test_config(),
        pool.clone(),
        board2,
        MapGenParams::default_with_seed(2),
        1,
    ));
    *restarted.phase_override.write() = Some(SeasonPhase::Active);
    restarted
        .cache_admin_session("adm_gen_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;

    // 世代が異なる同名・同IDのテストデータを作成し、名前一致でも世代照合だけで拒否されることを独立に検証する
    let new_u1 = insert_test_user(&restarted.pool, "old_alice", "tok_na").await;
    let new_u2 = insert_test_user(&restarted.pool, "old_bob", "tok_nb").await;
    assert_eq!(new_u1, u1, "再生成後に同じ user_id が再採番される前提");
    assert_eq!(new_u2, u2);
    create_faction(
        ConnectInfo(addr),
        State(restarted.clone()),
        auth_headers("tok_na"),
        Json(CreateFactionPayload {
            name: "旧勢力".into(),
            color_id: 3,
            x: Some(25),
            y: Some(25),
            expected_ap_cost: None,
        }),
    )
    .await;
    let new_fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧勢力'")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    assert_eq!(new_fid, old_fid, "再生成後に同じ faction_id が再採番される前提");

    // 同名・同ID・同所属でも旧世代の勢力削除・ユーザー削除・引き継ぎがすべて世代不一致 (409) で拒否されること
    let stale_fac_del = admin_delete_faction(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Path(old_fid),
        Some(Json(AdminDeleteFactionPayload {
            entity_generation: stale_gen.clone(),
            expected_name: "旧勢力".into(),
        })),
    )
    .await;
    assert_eq!(stale_fac_del.status(), StatusCode::CONFLICT);
    let stale_fac_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_fac_del.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_fac_json["code"], "entity_generation_mismatch");

    let stale_user_del = admin_delete_user(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Path(u1),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: stale_gen.clone(),
            expected_username: "old_alice".into(),
            expected_faction_id: old_fid,
            expected_outcome: ExpectedUserDeleteOutcome::DissolveFaction,
        })),
    )
    .await;
    assert_eq!(stale_user_del.status(), StatusCode::CONFLICT);
    let stale_user_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_user_del.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_user_json["code"], "entity_generation_mismatch");

    let stale_merge = admin_merge_user(
        ConnectInfo(addr),
        State(restarted.clone()),
        adm_headers.clone(),
        Json(AdminMergeUserPayload {
            target_user_id: u1,
            source_user_id: u2,
            entity_generation: stale_gen,
            expected_target_username: "old_alice".into(),
            expected_source_username: "old_bob".into(),
        }),
    )
    .await;
    assert_eq!(stale_merge.status(), StatusCode::CONFLICT);
    let stale_merge_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(stale_merge.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(stale_merge_json["code"], "entity_generation_mismatch");

    // 新世代のユーザー・勢力がすべて無傷で残っていること
    let user_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    let fac_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions")
        .fetch_one(&restarted.pool)
        .await
        .unwrap();
    assert_eq!(user_cnt, 2);
    assert_eq!(fac_cnt, 1);
}

#[tokio::test]
async fn admin_delete_user_rejects_unexpected_dissolution_or_affiliation_change() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let leader = insert_test_user(&state.pool, "guard_leader", "tok_gl").await;
    let member = insert_test_user(&state.pool, "guard_member", "tok_gm").await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_gl"),
        Json(CreateFactionPayload {
            name: "解散防止検証国".into(),
            color_id: 4,
            x: Some(30),
            y: Some(30),
            expected_ap_cost: None,
        }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '解散防止検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_gm"),
        Path(fid),
    )
    .await;

    state
        .cache_admin_session("adm_out_tok".into(), "admin".into(), Utc::now().timestamp() + 3600)
        .await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_out_tok"));
    let cur_gen = state.current_entity_generation().await.unwrap();

    // メンバーが脱退して勢力主だけになった（引き継ぎ確認後にソロ勢力化）
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_gm"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1) 引き継ぎ前提 (transfer_leader) のまま削除要求すると 409 で拒否され解散されないこと
    let rej_transfer = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(leader),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen.clone(),
            expected_username: "guard_leader".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::TransferLeader,
        })),
    )
    .await;
    assert_eq!(rej_transfer.status(), StatusCode::CONFLICT);
    let rej_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rej_transfer.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(rej_json["code"], "delete_outcome_dissolve_required");

    // 2) 脱退済みメンバーに対して旧所属 (fid) のまま削除要求しても 409 で拒否されること
    let rej_aff = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Path(member),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen.clone(),
            expected_username: "guard_member".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::UserOnly,
        })),
    )
    .await;
    assert_eq!(rej_aff.status(), StatusCode::CONFLICT);
    let rej_aff_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(rej_aff.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(rej_aff_json["code"], "delete_outcome_mismatch");

    // 勢力と両ユーザーが無傷で残っていること
    let fac_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(fac_cnt, 1);

    // 3) 解散を明示確認 (dissolve_faction) して再送すれば成功すること
    let ok_dissolve = admin_delete_user(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(leader),
        Some(Json(AdminDeleteUserPayload {
            entity_generation: cur_gen,
            expected_username: "guard_leader".into(),
            expected_faction_id: fid,
            expected_outcome: ExpectedUserDeleteOutcome::DissolveFaction,
        })),
    )
    .await;
    assert_eq!(ok_dissolve.status(), StatusCode::OK);
    let fac_cnt_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(fac_cnt_after, 0);
}

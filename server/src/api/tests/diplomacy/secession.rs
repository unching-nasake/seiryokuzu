use super::*;

#[tokio::test]
async fn secede_from_faction_creates_new_faction_updates_board_starts_war_and_enforces_guards() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // 一連の確認・競合・再保存を時間経過による認証枠の回復に依存させない。
    let mut fixture = AppState::new(test_config(), pool, board, params, 1);
    fixture.ip_limiter = crate::auth::RateLimiter::with_burst(32.0, 10.0);
    fixture.account_limiter = crate::auth::RateLimiter::with_burst(32.0, 10.0);
    let state = Arc::new(fixture);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "sec_leader", "tok_sec_l").await;
    let rebel = insert_test_user(&state.pool, "sec_rebel", "tok_sec_r").await;
    let bystander = insert_test_user(&state.pool, "sec_bystander", "tok_sec_b").await;
    let addr_l: SocketAddr = "198.51.100.11:12345".parse().unwrap();
    let addr_r: SocketAddr = "198.51.100.12:12345".parse().unwrap();
    let addr_b: SocketAddr = "198.51.100.13:12345".parse().unwrap();

    // 勢力設立 (10,10)
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sec_l"),
            Json(CreateFactionPayload {
                name: "本国藩".into(),
                color_id: 2,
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
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sec_b"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // rebel 用に中核1マス(11,10, 層4)＋非中核5マス(12..=16, 10, 層3)を配置
    {
        let mut b = state.board.write();
        let idx_c = b.idx(11, 10);
        b.cells[idx_c].faction_id = orig_fid as u16;
        b.cells[idx_c].color_id = 2;
        b.cells[idx_c].layers = 4;
        b.cells[idx_c].set_core(true);
        b.set_painter_in_place(11, 10, rebel as u32);
        b.mark_chunk_dirty(11, 10);
        for x in 12usize..=16 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 2;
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

    let sid = state.current_season_id();
    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_l = state.board.read().preview_secession(orig_fid as u16, leader as u32, min_pct, max_pct);
    let prev_b = state.board.read().preview_secession(orig_fid as u16, bystander as u32, min_pct, max_pct);
    let prev_r = state.board.read().preview_secession(orig_fid as u16, rebel as u32, min_pct, max_pct);
    let confirm_l = crate::api::secession::secession_confirmation_token("tok_sec_l", sid, leader, orig_fid, min_pct, max_pct, prev_l.estimated_min_secede_cells, prev_l.estimated_max_secede_cells);
    let confirm_b = crate::api::secession::secession_confirmation_token("tok_sec_b", sid, bystander, orig_fid, min_pct, max_pct, prev_b.estimated_min_secede_cells, prev_b.estimated_max_secede_cells);
    let confirm_r = crate::api::secession::secession_confirmation_token("tok_sec_r", sid, rebel, orig_fid, min_pct, max_pct, prev_r.estimated_min_secede_cells, prev_r.estimated_max_secede_cells);

    // 1) 勢力主は独立拒否 (400)
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sec_l"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "違法独立".into(),
                expected_ap_cost: Some(500),
                color_id: 9,
                confirmation_token: Some(confirm_l),
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // キャッシュだけに残ったセッションでは別利用者のAPを返さない。
    let preview_uid = state.resolve_active_user_session("tok_sec_b").await.unwrap();
    state.cache_user_session("stale_preview".into(), preview_uid, Utc::now().timestamp() + 3600);
    let stale = preview_secession(
        ConnectInfo(addr_b), State(state.clone()), auth_headers("stale_preview"), Path(orig_fid),
    ).await;
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
    {
        let _writing = state.action_mutex.lock().await;
        let unstable = preview_secession(
            ConnectInfo(addr_b), State(state.clone()), auth_headers("tok_sec_b"), Path(orig_fid),
        ).await;
        assert_eq!(unstable.status(), StatusCode::CONFLICT);
    }

    // 評価が盤面読み取りを待つ間に、盤面世代を変えず領土割合だけを更新する。
    {
        let board = state.board.clone();
        let (ready, locked) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let hold = tokio::task::spawn_blocking(move || {
            let _guard = board.write();
            ready.send(()).unwrap();
            wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        });
        locked.await.unwrap();
        let permits = state.encirclement_diag_sem.available_permits();
        let before = state.current_game_rules().secession_territory_min_pct;
        let preview = preview_secession(
            ConnectInfo(addr_b), State(state.clone()), auth_headers("tok_sec_b"), Path(orig_fid),
        );
        let change = async {
            while state.encirclement_diag_sem.available_permits() == permits {
                tokio::task::yield_now().await;
            }
            state.game_rules.write().secession_territory_min_pct = before + 1;
            release.send(()).unwrap();
        };
        let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(preview, change)
        }).await.unwrap();
        hold.await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        state.game_rules.write().secession_territory_min_pct = before;
    }

    // 2) 記録マス0の bystander はプレビュー不可・実行 400
    let prev_b = preview_secession(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_sec_b"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_b.status(), StatusCode::OK);
    let prev_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_b.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prev_b_json["can_secede"], false);
    assert_eq!(prev_b_json["secedable_cells"], 0);

    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sec_b"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "無マス独立".into(),
                expected_ap_cost: Some(500),
                color_id: 9,
                confirmation_token: Some(confirm_b.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 3) 既存色重複は 409 Conflict
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "反乱軍".into(),
                expected_ap_cost: Some(500),
                color_id: 2,
                confirmation_token: Some(confirm_r.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 4) rebel プレビュー確認 & 正常分離独立（分離独立前に自動塗り設定を入れておき、独立後にリセットされることも検証）
    sqlx::query(
        "UPDATE users SET auto_paint_enabled = 1, auto_paint_mode = 'targeted', auto_paint_targets = '{\"rects\":[{\"x1\":10,\"y1\":10,\"x2\":12,\"y2\":12}],\"cells\":[]}', auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 99 WHERE id = ?",
    )
    .bind(rebel)
    .execute(&state.pool)
    .await
    .unwrap();

    // 地盤・期間を満たしてもAP不足なら直接実行できず、所属と残高は維持される。
    state.game_rules.write().secession_min_cluster = 6;
    sqlx::query("UPDATE membership_clock SET ticks = ticks + 50")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap = 499 WHERE id = ?")
        .bind(rebel).execute(&state.pool).await.unwrap();
    let denied = secede_from_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "独立連邦".into(),
            expected_ap_cost: Some(500),
            color_id: 18,
            confirmation_token: Some(confirm_r.clone()),
        }),
    ).await;
    assert_eq!(denied.status(), StatusCode::CONFLICT);
    let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
        .bind(rebel).fetch_one(&state.pool).await.unwrap();
    assert_eq!(unchanged, (orig_fid, 499));

    // 独立後の塗り検証用に100 AP残す。
    sqlx::query("UPDATE users SET ap = 600 WHERE id = ?")
        .bind(rebel).execute(&state.pool).await.unwrap();
    let prev_r = preview_secession(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_r.status(), StatusCode::OK);
    let prev_r_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_r.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prev_r_json["largest_cluster"], 6);
    assert_eq!(prev_r_json["membership_ticks"], 50);
    assert_eq!(prev_r_json["can_secede"], true);
    assert_eq!(prev_r_json["secedable_cells"], 6);
    assert_eq!(prev_r_json["secession_min_pct"], 25);
    assert_eq!(prev_r_json["secession_max_pct"], 75);
    assert_eq!(prev_r_json["estimated_min_secede_cells"], 2);
    assert_eq!(prev_r_json["estimated_max_secede_cells"], 5);
    assert_eq!(prev_r_json["fixed_core_count"], 1);
    assert_eq!(prev_r_json["origin_would_extinct"], false);

    // 残高は十分でも、表示後に消費APが変わった場合は再確認が必要。
    assert_eq!(prev_r_json["secession_ap_cost"], 500);
    let prev_r_token = prev_r_json["confirmation_token"].as_str().unwrap().to_string();
    assert_eq!(prev_r_token, confirm_r);

    let version_before = state.user_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire);
    let (tx1, mut rx1) = tokio::sync::mpsc::channel(32);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(32);
    state.register_ws_user_sender(rebel, "tok_sec_r".into(), tx1);
    state.register_ws_user_sender(rebel, "tok_sec_r".into(), tx2);
    state.game_rules.write().secession_ap_cost = 501;
    for expected_ap_cost in [Some(500), None] {
        let response = secede_from_faction(
            ConnectInfo(addr_r), State(state.clone()), auth_headers("tok_sec_r"), Path(orig_fid),
            Json(SecedePayload {
                name: "独立連邦".into(),
                color_id: 18,
                expected_ap_cost,
                confirmation_token: Some(prev_r_token.clone()),
            }),
        ).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel).fetch_one(&state.pool).await.unwrap();
        assert_eq!(unchanged, (orig_fid, 600));
    }
    assert_eq!(state.user_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire), version_before);
    assert!(rx1.try_recv().is_err() && rx2.try_recv().is_err());
    state.game_rules.write().secession_ap_cost = 500;

    // 非アクティブフェーズ中はプレビューAPIも can_secede=false と理由を返すこと
    for (phase, expected_reason) in [
        (SeasonPhase::Preparation, "準備フェーズ中は分離独立できません"),
        (SeasonPhase::Frozen, "凍結フェーズ中は分離独立できません"),
    ] {
        *state.phase_override.write() = Some(phase);
        let prev_locked = preview_secession(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
        )
        .await;
        assert_eq!(prev_locked.status(), StatusCode::OK);
        let prev_locked_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(prev_locked.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(prev_locked_json["can_secede"], false);
        assert_eq!(prev_locked_json["block_reason"], expected_reason);
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 分離直前に母国へ同盟国を追加。開戦時点の通知先は古い外交一覧に依存させない。
    sqlx::query("INSERT INTO users (id, username, password_hash, faction_id, created_at)
                 VALUES (730, 'ally_member', 'h', 42, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                 VALUES (42, 1, '同盟国', 42, 730, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (42, 730, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (7, 1, '防衛同盟', 7)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 7, ?), (1, 7, 42)")
        .bind(orig_fid).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET protection_remaining_ticks=5 WHERE id=42")
        .execute(&state.pool).await.unwrap();
    let refresh = || async {
        let resp = preview_secession(ConnectInfo(addr_r), State(state.clone()), auth_headers("tok_sec_r"), Path(orig_fid)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap()
    };
    let allied = refresh().await;
    assert_ne!(allied["confirmation_token"], prev_r_token);
    sqlx::query("INSERT INTO users(id,username,password_hash,faction_id,created_at) VALUES
        (731,'suz','h',43,'2026'), (732,'invite','h',44,'2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions (id,season_id,name,color_id,leader_user_id,created_at) VALUES
        (43,1,'宗主',43,731,'2026'), (44,1,'宗主同盟',44,732,'2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliances (id,season_id,name,color_id) VALUES (8,1,'宗主側',8)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id,alliance_id,faction_id) VALUES (1,8,43),(1,8,44)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,43,?,'2026')")
        .bind(orig_fid).execute(&state.pool).await.unwrap();
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let stale = secede_from_faction(
        ConnectInfo(addr_r), State(state.clone()), auth_headers("tok_sec_r"), Path(orig_fid),
        Json(SecedePayload {
            name: "独立連邦".into(), expected_ap_cost: Some(500), color_id: 18,
            confirmation_token: Some(allied["confirmation_token"].as_str().unwrap().into()),
        }),
    ).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert!(bcast_rx.try_recv().is_err());
    let unchanged: (i64,i64,i64) = sqlx::query_as(
        "SELECT ap,faction_id,(SELECT count(*) FROM factions WHERE name='独立連邦') FROM users WHERE id=?"
    ).bind(rebel).fetch_one(&state.pool).await.unwrap();
    assert_eq!(unchanged, (600,orig_fid,0));
    let fresh = refresh().await;
    let defenders = fresh["defenders"].as_array().unwrap();
    assert!(defenders.iter().any(|d| d["id"] == 43 && d["immediate"] == true));
    assert!(defenders.iter().any(|d| d["id"] == 44 && d["immediate"] == false));
    let prev_r_token = fresh["confirmation_token"].as_str().unwrap().to_owned();
    let sec_resp = secede_from_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "独立連邦".into(),
            expected_ap_cost: Some(500),
            color_id: 18,
            confirmation_token: Some(prev_r_token),
        }),
    )
    .await;
    assert_eq!(sec_resp.status(), StatusCode::CREATED);
    let sec_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(sec_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let new_fid = sec_json["id"].as_i64().unwrap();
    let remaining_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(rebel).fetch_one(&state.pool).await.unwrap();
    assert_eq!(remaining_ap, 100);
    for rx in [&mut rx1, &mut rx2] {
        let frame = rx.try_recv().unwrap();
        let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        assert_eq!(event["type"], "ap_synced");
        assert_eq!(event["ap"], remaining_ap);
        assert_eq!(event["ap_version"], version_before + 1);
    }
    let seceded_cells = sec_json["seceded_cells"].as_i64().unwrap();
    assert!((2..=5).contains(&seceded_cells), "seceded_cells={}", seceded_cells);
    assert_eq!(sec_json["war_declared"], true);
    assert_eq!(sec_json["origin_extinct"], false);

    // 分離独立後は旧勢力の自動塗り設定がすべて安全にリセットされていること
    let (ap_en, ap_mode, ap_targets, ap_strat, ap_sfid): (i64, String, String, String, i64) =
        sqlx::query_as(
            "SELECT auto_paint_enabled, auto_paint_mode, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
        )
        .bind(rebel)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_en, 0);
    assert_eq!(ap_mode, "all");
    assert_eq!(ap_targets, "{}");
    assert_eq!(ap_strat, "default");
    assert_eq!(ap_sfid, 0);

    // 新勢力のパラメータ（初期中核使用済み・保護期間0）確認＆元勢力の防衛参戦で保護も解除されること
    let (init_used, prot, terr, cores): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT initial_core_used, protection_remaining_ticks, territory_count, core_count FROM factions WHERE id = ?",
    )
    .bind(new_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        init_used,
        state
            .current_game_rules()
            .initial_core_quota
            .max(crate::board::MAX_INITIAL_CORE_QUOTA) as i64
    );
    assert_eq!(prot, 0);
    assert_eq!(terr, seceded_cells);
    assert!(cores >= 1);
    let orig_prot: i64 = sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = ?")
        .bind(orig_fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(orig_prot, 0, "分離独立時は元勢力も防衛参戦により保護が解除される");

    let faction_logs: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "SELECT user_id, target_faction_id, visibility, summary FROM player_logs
         WHERE season_id = 1 AND category = 'faction' AND faction_id = ?",
    )
    .bind(new_fid)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        faction_logs,
        vec![(
            rebel,
            orig_fid,
            crate::db::LOG_VISIBILITY_PUBLIC,
            "「本国藩」から「独立連邦」が独立".into(),
        )]
    );

    let sec_log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'diplomacy' AND faction_id = ? ORDER BY id DESC LIMIT 1",
    )
    .bind(new_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        sec_log_summary,
        format!(
            "「本国藩」から分離独立し「独立連邦」設立・開戦（{}マス）",
            seceded_cells
        )
    );
    assert!(!sec_log_summary.contains("うち中核") && !sec_log_summary.contains("をもって"));

    // 盤面反映確認（新勢力に持ち出されたマスは層数1へリセット＆塗りプレイヤー維持、残余分は塗り記録クリア）
    {
        let b = state.board.read();
        let mut moved_cnt = 0;
        let mut cleared_rem_cnt = 0;
        for x in 11usize..=16 {
            let c = b.cells[b.idx(x, 10)];
            if c.faction_id == new_fid as u16 {
                moved_cnt += 1;
                assert_eq!(c.color_id, 18);
                assert_eq!(c.layers, 1);
                assert_eq!(b.painter_at(x, 10), rebel as u32);
            } else {
                assert_eq!(c.faction_id, orig_fid as u16);
                assert_eq!(b.painter_at(x, 10), 0);
                cleared_rem_cnt += 1;
            }
        }
        assert_eq!(moved_cnt as i64, seceded_cells);
        assert_eq!(cleared_rem_cnt as i64, 6 - seceded_cells);
    }

    // 元勢力との自動開戦レコード確認
    let (fa, fb) = war_pair(new_fid as u16, orig_fid as u16);
    let att_fid: i64 = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id = 1 AND faction_a = ? AND faction_b = ?",
    )
    .bind(fa)
    .bind(fb)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(att_fid, new_fid);

    // イベント配信確認
    let mut saw_seceded = false;
    let mut saw_war = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_seceded" {
                saw_seceded = true;
            } else if ev["type"] == "war_declared" && ev["attacker_faction_id"] == new_fid {
                assert_eq!(ev["attacker_allies"], serde_json::json!([]));
                assert_eq!(ev["defender_allies"], serde_json::json!([42]));
                assert_eq!(ev["defender_suzerain_id"], 43);
                assert!(ev["protection_broken_faction_ids"].as_array().unwrap()
                    .contains(&serde_json::json!(42)));
                let remaining: i64 = sqlx::query_scalar(
                    "SELECT protection_remaining_ticks FROM factions WHERE id=42",
                ).fetch_one(&state.pool).await.unwrap();
                assert_eq!(remaining, 0);
                saw_war = true;
            }
        }
    }
    assert!(saw_seceded && saw_war);
    let ally_notices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id=730 AND title='同盟国の防衛'"
    ).fetch_one(&state.pool).await.unwrap();
    assert_eq!(ally_notices, 1);

    // 管理者が後から initial_core_quota を最大値 (1000) へ引き上げても、分離独立勢力には初期中核枠が復活しないこと
    {
        let prev_rules = state.current_game_rules();
        let mut raised_rules = prev_rules;
        raised_rules.initial_core_quota = crate::board::MAX_INITIAL_CORE_QUOTA;
        *state.game_rules.write() = raised_rules;

        let core_x = {
            let mut b = state.board.write();
            let cx = (11usize..=16)
                .find(|&x| {
                    let c = b.cells[b.idx(x, 10)];
                    c.faction_id == new_fid as u16 && c.is_core()
                })
                .expect("分離独立勢力の中核マスが見つかりません");
            let target_idx = b.idx(cx, 11);
            b.cells[target_idx].terrain = 1;
            b.cells[target_idx].faction_id = 0;
            b.cells[target_idx].set_core(false);
            b.cells[target_idx].old_core_faction = 0;
            b.cells[target_idx].set_old_core_ttl(0);
            b.mark_chunk_dirty(cx, 11);
            cx
        };

        let reply = crate::ws::process_cell_action_for_user(
            &state,
            "127.0.0.1",
            rebel,
            crate::protocol::ClientActionMsg {
                x: core_x as u16,
                y: 11,
                mode: crate::board::ActionMode::Paint,
                color_id: 18,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
        )
        .await;
        assert_eq!(reply.first().copied(), Some(crate::protocol::OP_SERVER_ACTION_RESULT));
        assert_eq!(reply.get(1).copied(), Some(crate::protocol::STATUS_OK));

        {
            let b = state.board.read();
            let painted = b.cells[b.idx(core_x, 11)];
            assert_eq!(painted.faction_id, new_fid as u16);
            assert!(
                !painted.is_core(),
                "initial_core_quota 引き上げ後でも分離独立勢力の中核隣接空き地は即時中核化されないべきです"
            );
        }
        let used_after_paint: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = ?")
                .bind(new_fid)
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(used_after_paint, crate::board::MAX_INITIAL_CORE_QUOTA as i64);

        *state.game_rules.write() = prev_rules;
    }

    // クールダウン中は同ユーザーの新規勢力設立が 429 になること
    let _ = dissolve_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(new_fid),
    )
    .await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Json(CreateFactionPayload {
                name: "連続設立".into(),
                color_id: 21,
                x: Some(50),
                y: Some(50),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn secede_from_faction_rejects_mismatched_confirmation_token_and_preserves_state() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader = insert_test_user(&state.pool, "sec_m_leader", "tok_sm_l").await;
    let member_a = insert_test_user(&state.pool, "sec_m_a", "tok_sm_a").await;
    let member_b = insert_test_user(&state.pool, "sec_m_b", "tok_sm_b").await;
    for uid in [leader, member_a, member_b] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    let addr_l = SocketAddr::from(([127, 0, 0, 11], 12345));
    let addr_a = SocketAddr::from(([127, 0, 0, 12], 12345));
    let addr_b = SocketAddr::from(([127, 0, 0, 13], 12345));
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sm_l"),
            Json(CreateFactionPayload {
                name: "共通母国".into(),
                color_id: 2,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let sid = state.current_season_id();
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for (addr, tok) in [(addr_a, "tok_sm_a"), (addr_b, "tok_sm_b")] {
        assert_eq!(
            join_faction(ConnectInfo(addr), State(state.clone()), auth_headers(tok), Path(orig_fid))
                .await
                .status(),
            StatusCode::OK
        );
    }

    // 両メンバーとも分離独立可能な自塗りマスを所持させる
    {
        let mut b = state.board.write();
        for (y, uid) in [(11usize, member_a), (12usize, member_b)] {
            let idx_c = b.idx(10, y);
            b.cells[idx_c].faction_id = orig_fid as u16;
            b.cells[idx_c].color_id = 2;
            b.cells[idx_c].layers = 4;
            b.cells[idx_c].set_core(true);
            b.set_painter_in_place(10, y, uid as u32);
            b.mark_chunk_dirty(10, y);
            for x in 11usize..=13 {
                let idx = b.idx(x, y);
                b.cells[idx].faction_id = orig_fid as u16;
                b.cells[idx].color_id = 2;
                b.cells[idx].layers = 3;
                b.set_painter_in_place(x, y, uid as u32);
                b.mark_chunk_dirty(x, y);
            }
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 9, core_count = 3 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    // member_a がプレビューを確認してトークンを取得
    let prev_a = preview_secession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_sm_a"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_a.status(), StatusCode::OK);
    let prev_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_a.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(prev_a_json["can_secede"], true);
    let token_a = prev_a_json["confirmation_token"].as_str().unwrap().to_string();

    // 同一勢力の別アカウント member_b が member_a の確認トークンで実行 -> 409 で拒否され、AP・領土・外交不変
    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_b = state.board.read().preview_secession(orig_fid as u16, member_b as u32, min_pct, max_pct);
    let other_sess_token = crate::api::secession::secession_confirmation_token("tok_sm_b_old", sid, member_b, orig_fid, min_pct, max_pct, prev_b.estimated_min_secede_cells, prev_b.estimated_max_secede_cells);
    for bad_token in [None, Some(token_a.clone()), Some(other_sess_token)] {
        let resp = secede_from_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sm_b"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "誤独立国".into(),
                color_id: 18,
                expected_ap_cost: Some(100),
                confirmation_token: bad_token,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(member_b)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(unchanged, (orig_fid, 500));
        let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(wars_cnt, 0);
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 12)].faction_id, orig_fid as u16);
    }

    // 確認した本人 member_a の同一セッションなら通常どおり成立する
    let ok_resp = secede_from_faction(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_sm_a"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "正規独立国".into(),
            color_id: 18,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_a),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn secession_rejects_pct_rule_change_and_legacy_token() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
        rules.secession_territory_min_pct = 75;
        rules.secession_territory_max_pct = 75;
    }

    let sid = state.current_season_id();
    let leader = insert_test_user(&state.pool, "pct_leader", "tok_pct_l").await;
    let rebel = insert_test_user(&state.pool, "pct_rebel", "tok_pct_r").await;
    for uid in [leader, rebel] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let addr_l: SocketAddr = "127.0.0.1:41900".parse().unwrap();
    let addr: SocketAddr = "127.0.0.1:41901".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pct_l"),
            Json(CreateFactionPayload {
                name: "元勢力PCT".into(),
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
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_pct_r"), Path(orig_fid))
            .await
            .status(),
        StatusCode::OK
    );

    // 元勢力の中核 (leader が塗った 2 マス) + rebel が塗った 8 マス
    {
        let mut b = state.board.write();
        for x in 10usize..12 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 3;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(true);
            b.set_painter_in_place(x, 10, leader as u32);
            b.mark_chunk_dirty(x, 10);
        }
        for x in 12usize..20 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 3;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 10, core_count = 2 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1) 75% 固定の状態でプレビュー取得
    let prev_75 = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_75.status(), StatusCode::OK);
    let prev_75_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_75.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(prev_75_json["can_secede"], true);
    assert_eq!(prev_75_json["secession_min_pct"], 75);
    assert_eq!(prev_75_json["secession_max_pct"], 75);
    let token_75 = prev_75_json["confirmation_token"].as_str().unwrap().to_string();

    // 旧形式の確認トークン（持ち出し率を含まない v1 形式）は 409 で拒否される
    let legacy_token = crate::api::hash_session_token(&format!(
        "secede:tok_pct_r:{sid}:{rebel}:{orig_fid}"
    ));
    let legacy_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "旧トークン独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(legacy_token),
        }),
    )
    .await;
    assert_eq!(legacy_resp.status(), StatusCode::CONFLICT);

    // 2) AP消費は 100 のまま、持ち出し率だけ 75% 固定 -> 25% 固定へ変更
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 25;
        rules.secession_territory_max_pct = 25;
    }

    // 通知遅延などで 75% 見積もり時のトークンのまま確定送信 -> 409 で拒否され、AP・領土・塗り記録・戦争状態は不変
    let stale_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "遅延独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_75.clone()),
        }),
    )
    .await;
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);

    let (ufid, uap): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
        .bind(rebel)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!((ufid, uap), (orig_fid, 500));
    let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
        .bind(sid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars_cnt, 0);
    {
        let b = state.board.read();
        for x in 12..20 {
            let idx = b.idx(x, 10);
            assert_eq!(b.cells[idx].faction_id, orig_fid as u16);
            assert_eq!(b.cell_painters[idx], rebel as u32);
        }
    }

    // 3) 書き込み TX 待機中に 25% -> 50% へ変更された場合も確定直前に 409 で拒否され状態不変
    let prev_25 = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_25.status(), StatusCode::OK);
    let prev_25_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_25.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let token_25 = prev_25_json["confirmation_token"].as_str().unwrap().to_string();
    assert_ne!(token_25, token_75);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = token_25.clone();
        let h = tokio::spawn(async move {
            secede_from_faction(
                ConnectInfo(addr),
                State(st),
                auth_headers("tok_pct_r"),
                Path(orig_fid),
                Json(SecedePayload {
                    name: "競合独立".into(),
                    color_id: 19,
                    expected_ap_cost: Some(100),
                    confirmation_token: Some(tok),
                }),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        {
            let mut rules = state.game_rules.write();
            rules.secession_territory_min_pct = 50;
            rules.secession_territory_max_pct = 50;
        }
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::CONFLICT);
        let (ufid2, uap2): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!((ufid2, uap2), (orig_fid, 500));
        let wars_cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(wars_cnt2, 0);
        let b = state.board.read();
        for x in 12..20 {
            let idx = b.idx(x, 10);
            assert_eq!(b.cells[idx].faction_id, orig_fid as u16);
            assert_eq!(b.cell_painters[idx], rebel as u32);
        }
    }

    // 4) 25% 固定に戻して再確認済みトークンで確定すれば 25% (8マス中2マス) で成立する
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 25;
        rules.secession_territory_max_pct = 25;
    }
    let ok_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "正規25独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_25),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    let ok_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(ok_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(ok_json["seceded_cells"], 2);
}

#[tokio::test]
async fn secession_rejects_stale_estimated_range_and_allows_unrelated_board_change() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:1234".parse().unwrap();
    let sid = state.current_season_id();
    let now = crate::db::now_rfc3339();
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 50;
        rules.secession_territory_max_pct = 50;
        rules.secession_min_cluster = 0;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader = insert_test_user(&state.pool, "sec_rng_l", "tok_rng_l").await;
    let rebel = insert_test_user(&state.pool, "sec_rng_r", "tok_rng_r").await;
    sqlx::query("UPDATE users SET ap=500 WHERE id IN (?,?)")
        .bind(leader)
        .bind(rebel)
        .execute(&state.pool)
        .await
        .unwrap();
    let orig_fid: i64 = sqlx::query_scalar(
        "INSERT INTO factions(season_id,name,color_id,leader_user_id,initial_core_used,created_at) VALUES(1,'元国',1,?,0,?) RETURNING id",
    )
    .bind(leader)
    .bind(&now)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id=? WHERE id IN (?,?)")
        .bind(orig_fid)
        .bind(leader)
        .bind(rebel)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members(user_id,faction_id,joined_tick,joined_at) VALUES(?,?,0,?)")
        .bind(rebel)
        .bind(orig_fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 元勢力に残す中核(leader塗り) + rebel塗りの非中核200マス
    {
        let mut b = state.board.write();
        let idx0 = b.idx(0, 0);
        b.cells[idx0].faction_id = orig_fid as u16;
        b.cells[idx0].color_id = 1;
        b.cells[idx0].layers = 1;
        b.cells[idx0].set_core(true);
        b.set_painter_in_place(0, 0, leader as u32);
        b.mark_chunk_dirty(0, 0);
        for i in 0..200usize {
            let x = 2 + (i % 20);
            let y = 2 + (i / 20);
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, y, rebel as u32);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();

    let prev1_resp = preview_secession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_rng_r"), Path(orig_fid)).await;
    assert_eq!(prev1_resp.status(), StatusCode::OK);
    let prev1_bytes = axum::body::to_bytes(prev1_resp.into_body(), usize::MAX).await.unwrap();
    let prev1: serde_json::Value = serde_json::from_slice(&prev1_bytes).unwrap();
    assert_eq!(prev1["estimated_min_secede_cells"], 100);
    assert_eq!(prev1["estimated_max_secede_cells"], 100);
    let tok1 = prev1["confirmation_token"].as_str().unwrap().to_string();

    // 表示範囲に影響しない別マスの変更は旧トークンのまま一致する
    {
        let mut b = state.board.write();
        let idx = b.idx(60, 60);
        b.cells[idx].faction_id = orig_fid as u16;
        b.cells[idx].color_id = 1;
        b.cells[idx].layers = 1;
        b.set_painter_in_place(60, 60, leader as u32);
        b.mark_chunk_dirty(60, 60);
    }
    state.flush_dirty_chunks().await.unwrap();
    let prev_unrelated = state.board.read().preview_secession(orig_fid as u16, rebel as u32, 50, 50);
    assert_eq!(prev_unrelated.estimated_min_secede_cells, 100);
    assert_eq!(prev_unrelated.estimated_max_secede_cells, 100);

    // rebel の非中核候補を 200 -> 100 へ減らす（独立資格は維持）
    {
        let mut b = state.board.write();
        for i in 100..200usize {
            let x = 2 + (i % 20);
            let y = 2 + (i / 20);
            b.set_painter_in_place(x, y, leader as u32);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();

    let stale_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rng_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "範囲変更独立".into(),
            color_id: 9,
            expected_ap_cost: Some(100),
            confirmation_token: Some(tok1),
        }),
    )
    .await;
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);
    let (ap_after_stale, fid_after_stale): (i64, i64) =
        sqlx::query_as("SELECT ap, faction_id FROM users WHERE id=?")
            .bind(rebel)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ap_after_stale, 500);
    assert_eq!(fid_after_stale, orig_fid);
    let wars_after_stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=?")
        .bind(sid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars_after_stale, 0);

    // 再確認トークンでは成立する
    let prev2_resp = preview_secession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_rng_r"), Path(orig_fid)).await;
    assert_eq!(prev2_resp.status(), StatusCode::OK);
    let prev2_bytes = axum::body::to_bytes(prev2_resp.into_body(), usize::MAX).await.unwrap();
    let prev2: serde_json::Value = serde_json::from_slice(&prev2_bytes).unwrap();
    assert_eq!(prev2["estimated_min_secede_cells"], 50);
    assert_eq!(prev2["estimated_max_secede_cells"], 50);
    let tok2 = prev2["confirmation_token"].as_str().unwrap().to_string();

    let ok_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rng_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "範囲変更独立".into(),
            color_id: 9,
            expected_ap_cost: Some(100),
            confirmation_token: Some(tok2),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn secession_after_regeneration_survives_restart_only_on_same_board() {
    use std::sync::atomic::Ordering;
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams { width: 250, height: 250, ..MapGenParams::default_with_seed(1) };
    let mut tx = pool.begin().await.unwrap();
    crate::db::reset_season_entities_in_tx(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    let leader = insert_test_user(&pool, "sec_lead", "tok_p_l").await;
    let rebel = insert_test_user(&pool, "sec_rebel", "tok_p_r").await;
    let now = crate::db::now_rfc3339();
    let fid: i64 = sqlx::query_scalar(
        "INSERT INTO factions(season_id,name,color_id,leader_user_id,initial_core_used,created_at,territory_count,core_count) VALUES(1,'元国',1,?,0,?,101,1) RETURNING id"
    ).bind(leader).bind(&now).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE users SET ap=500, faction_id=?").bind(fid).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members(user_id,faction_id,joined_tick,joined_at) VALUES(?,?,0,?)")
        .bind(rebel).bind(fid).bind(&now).execute(&pool).await.unwrap();
    let mut board = Board::from_terrain(250, 250, &vec![1; 250 * 250]);
    for i in 0..=100 {
        let (x, y) = (i % 10, i / 10);
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid as u16;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(i == 0);
        board.set_painter_in_place(x, y, if i == 0 { leader } else { rebel } as u32);
    }
    let mut tx = pool.begin().await.unwrap();
    crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    tx.commit().await.unwrap();
    let restart = || async {
        let (board, params) = crate::db::load_existing_board_only(&pool, 1).await.unwrap().unwrap();
        let state = Arc::new(AppState::new(test_config(), pool.clone(), board, params, 1));
        let generation = crate::db::load_setting_strict(&pool, "entity_generation").await.unwrap().unwrap();
        state.persistent_board_generation.store(generation.parse().unwrap(), Ordering::Release);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        {
            let mut rules = state.game_rules.write();
            rules.secession_territory_min_pct = 50;
            rules.secession_territory_max_pct = 50;
            rules.secession_min_cluster = 0;
            rules.secession_min_ticks = 0;
            rules.secession_ap_cost = 100;
        }
        state
    };
    let addr: SocketAddr = "127.0.0.1:1234".parse().unwrap();
    let state = restart().await;
    state.map_generation.store(8, Ordering::Release);
    let response = preview_secession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_p_r"), Path(fid)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let preview: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(preview["board_id"], "1:1");
    drop(state);
    let state = restart().await;
    let post = |id: &'static str| {
        let mut headers = auth_headers("tok_p_r");
        headers.insert("x-secession-board-id", id.parse().unwrap());
        secede_from_faction(ConnectInfo(addr), State(state.clone()), headers, Path(fid), Json(SecedePayload {
            name: "新国".into(), color_id: 9, expected_ap_cost: Some(100),
            confirmation_token: Some(preview["confirmation_token"].as_str().unwrap().into()),
        }))
    };
    let account = || async {
        sqlx::query_as::<_, (i64, i64)>("SELECT ap, faction_id FROM users WHERE id=?")
            .bind(rebel).fetch_one(&pool).await.unwrap()
    };
    assert_eq!(post("1:0").await.status(), StatusCode::CONFLICT);
    assert_eq!(account().await, (500, fid));
    // 排他取得後のメモリ値が合っていても、書込先の永続世代が違えば棄却する。
    crate::db::save_setting(&pool, "entity_generation", "2").await.unwrap();
    assert_eq!(post("1:1").await.status(), StatusCode::CONFLICT);
    assert_eq!(account().await, (500, fid));
    crate::db::save_setting(&pool, "entity_generation", "1").await.unwrap();
    let response = post("1:1").await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let result: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_ne!(preview["board_generation"], result["board_generation"]);
    assert_eq!(preview["board_id"], result["board_id"]);
    assert_eq!(result["seceded_cells"], 50);
    let new_id = result["id"].as_i64().unwrap();
    assert!(!post("1:1").await.status().is_success());
    assert_eq!(account().await, (400, new_id));
    let (restored, _) = crate::db::load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(restored.cells.iter().filter(|c| c.faction_id == new_id as u16).count(), 50);
    assert_eq!(restored.cells.iter().filter(|c| c.faction_id == fid as u16).count(), 51);
}

#[tokio::test]
async fn territory_changes_commit_neighbor_recolor_and_log_together() {
    use crate::board::ActionMode;
    use crate::protocol::{ClientActionMsg, STATUS_OK};

    for operation in ["secede", "leader", "admin"] {
        let path = std::env::temp_dir().join(format!("territory-recolor-{}.db", rand::random::<u64>()));
        let pool = crate::db::init_db(&path).await.unwrap();
        // setup_territory_state は勢力主、副主、一般メンバー、敵勢力主の順で登録する。
        let mut board = Board::from_terrain(250, 250, &vec![1; 250 * 250]);
        for x in 10..=16 {
            let idx = board.idx(x, 10);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 3;
            board.cells[idx].set_core(x <= 11);
            if x > 10 {
                board.set_painter_in_place(x, 10, 3);
            }
        }
        let neighbor = board.idx(10, 11);
        board.cells[neighbor].faction_id = 2;
        board.cells[neighbor].color_id = 2;
        board.cells[neighbor].layers = 1;
        board.cells[neighbor].set_core(true);
        let state = crate::api::tests::abandon::setup_territory_state(board, pool).await;
        state.game_rules.write().secession_min_cluster = 6;
        sqlx::raw_sql("UPDATE membership_clock SET ticks=ticks+50;
            UPDATE users SET ap=600 WHERE id=3;
            UPDATE factions SET territory_count=7,core_count=2 WHERE id=1;
            DELETE FROM diplomacy_wars;").execute(&state.pool).await.unwrap();
        state.cache_admin_session("recolor_admin".into(), "admin".into(), Utc::now().timestamp()+3600).await;
        let frame = crate::ws::process_cell_action_for_user(&state, "127.0.0.1", 4,
            ClientActionMsg { x: 10, y: 11, mode: ActionMode::Recolor, color_id: 12,
                confirm_war: None, expected_faction_id: None, condition: None }).await;
        assert_eq!(frame[1], STATUS_OK);
        let addr = "127.0.0.1:12345".parse().unwrap();
        let execute = || async {
            match operation {
                "secede" => {
                    let preview = preview_secession(ConnectInfo(addr), State(state.clone()),
                        auth_headers("tok_ab_m"), Path(1)).await;
                    let body: serde_json::Value = serde_json::from_slice(
                        &axum::body::to_bytes(preview.into_body(), usize::MAX).await.unwrap()).unwrap();
                    let token = body["confirmation_token"].as_str().unwrap().to_owned();
                    secede_from_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ab_m"),
                        Path(1), Json(SecedePayload { name: "新勢力".into(), color_id: 18,
                            expected_ap_cost: Some(500), confirmation_token: Some(token) })).await
                }
                "leader" => dissolve_faction(ConnectInfo(addr), State(state.clone()),
                    auth_headers("tok_ab_l"), Path(1)).await,
                _ => admin_delete_faction(ConnectInfo(addr), State(state.clone()),
                    auth_headers("recolor_admin"), Path(1), delete_faction_payload(&state, 1).await).await,
            }
        };
        sqlx::query("CREATE TRIGGER reject_recolor BEFORE INSERT ON player_logs WHEN NEW.summary='(10,11) 色変更'
            BEGIN SELECT RAISE(ABORT,'recolor failure'); END").execute(&state.pool).await.unwrap();
        let failed = execute().await;
        assert!(failed.status().is_server_error(), "{operation}: {:?}", failed.status());
        assert_eq!(state.pending_recolor_logs.lock().len(), 1);
        assert_eq!(state.board.read().cells[neighbor].color_id, 12);
        let (before, _) = crate::db::load_or_init_board(&state.pool, 1, None).await.unwrap();
        assert_eq!(before.cells[neighbor].color_id, 2);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT faction_id FROM users WHERE id=3")
            .fetch_one(&state.pool).await.unwrap(), 1);
        sqlx::query("DROP TRIGGER reject_recolor").execute(&state.pool).await.unwrap();
        let response = execute().await;
        assert!(response.status().is_success(), "{operation}: {:?}", response.status());
        assert!(state.pending_recolor_logs.lock().is_empty());
        let count = "SELECT count(*) FROM player_logs WHERE summary='(10,11) 色変更'";
        let reopened = crate::db::init_db(&path).await.unwrap();
        let (after, _) = crate::db::load_or_init_board(&reopened, 1, None).await.unwrap();
        assert_eq!(after.cells[neighbor].color_id, 12);
        assert_eq!(sqlx::query_scalar::<_, i64>(count).fetch_one(&reopened).await.unwrap(), 1);
        state.flush_dirty_chunks().await.unwrap();
        assert_eq!(sqlx::query_scalar::<_, i64>(count).fetch_one(&reopened).await.unwrap(), 1);
        reopened.close().await;
        state.pool.close().await;
        crate::state::remove_test_db(&path).await;
    }
}

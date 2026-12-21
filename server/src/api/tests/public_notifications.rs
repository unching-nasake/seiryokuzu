use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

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
    for response in [online.await, factions.await, rankings.await, diplomacy.await] {
        assert_eq!(response.status(), StatusCode::OK);
    }
    let ttl = std::time::Duration::from_secs(60);
    assert!(state.read_online_users_cache(2, ttl).is_ok());
    assert!(state.read_factions_cache(2, ttl).is_ok());
    assert!(state.read_player_rankings_cache(2, ttl).is_ok());
    assert!(state.read_diplomacy_cache(2, ttl).is_ok());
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
async fn impersonate_ignores_bearer_admin_token_and_grant_ap_rejects_invalid_mode() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let uid = insert_test_user(&state.pool, "imp_u", "tok_imp_u").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    state.cache_admin_session(
        "adm_bearer_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer adm_bearer_tok"),
    );

    let epoch_before = state.current_session_cache_epoch();
    let imp_resp = admin_debug_impersonate(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminImpersonatePayload { user_id: uid, entity_generation: None }),
    )
    .await;
    assert_eq!(imp_resp.status(), StatusCode::OK);
    assert_eq!(
        state.current_session_cache_epoch(),
        epoch_before,
        "Bearer 管理者トークンを旧ユーザートークンとして誤認し世代を進めてはいけません"
    );

    let bad_mode = admin_debug_grant_ap(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Json(AdminGrantApPayload {
            entity_generation: None,
            expected_max_ap: None,
            expected_user_count: None,
            user_id: Some(uid),
            amount: 10,
            mode: Some("invalid".into()),
            operation_id: None,
        }),
    )
    .await;
    assert_eq!(bad_mode.status(), StatusCode::BAD_REQUEST);
}

#[test]
fn config_diff_summary_formats_only_changed_fields_with_before_and_after() {
    // 1. AP 設定
    let ap_base = crate::state::ApConfig::default();
    assert_eq!(format_ap_config_diff_summary(&ap_base, &ap_base), None);
    let ap_next = crate::state::ApConfig {
        initial_ap: ap_base.initial_ap + 10,
        refill_max: ap_base.refill_max + 5,
        endgame_threshold_pct: 0,
        endgame_ap_multiplier: 3.5,
        ..ap_base
    };
    assert_eq!(
        format_ap_config_diff_summary(&ap_base, &ap_next).as_deref(),
        Some(
            format!(
                "AP 設定を変更した（初期 {} AP → {} AP / 毎Tick補充 {}〜{} AP → {}〜{} AP / 終盤ブースト発動ライン 残り{}% → 無効 / 終盤ブースト倍率 ×{} → ×3.5）",
                ap_base.initial_ap,
                ap_next.initial_ap,
                ap_base.refill_min,
                ap_base.refill_max,
                ap_next.refill_min,
                ap_next.refill_max,
                ap_base.endgame_threshold_pct,
                ap_base.endgame_ap_multiplier
            )
            .as_str()
        )
    );

    // 2. コスト設定
    let cost_base = crate::board::CostConfig::default();
    assert_eq!(format_cost_config_diff_summary(&cost_base, &cost_base), None);
    let cost_next = crate::board::CostConfig {
        enemy_normal_multiplier: 1.5,
        core_distance_threshold: 20,
        encirclement_attack_discount_pct: 0,
        ..cost_base
    };
    assert_eq!(
        format_cost_config_diff_summary(&cost_base, &cost_next).as_deref(),
        Some(
            format!(
                "コスト設定を変更した（敵地 ×{} → ×1.5 / 中核距離閾値 {}マス → 20マス / 包囲攻撃ボーナス -{}% → 無効）",
                cost_base.enemy_normal_multiplier,
                cost_base.core_distance_threshold,
                cost_base.encirclement_attack_discount_pct,
            )
            .as_str()
        )
    );

    // 3. ゲームルール設定
    let rules_base = crate::board::GameRulesConfig::default();
    assert_eq!(
        format_rules_config_diff_summary(&rules_base, &rules_base),
        None
    );
    let rules_next = crate::board::GameRulesConfig {
        assimilation_max_distance: 0,
        encirclement_capture_ticks: 0,
        season_start_day: 6,
        season_start_hour: 20,
        season_start_minute: 30,
        secession_territory_min_pct: 20,
        recolor_penalty_threshold: 0,
        recolor_global_max_per_sec: 0,
        ..rules_base
    };
    let rules_summary = format_rules_config_diff_summary(&rules_base, &rules_next).unwrap();
    assert!(rules_summary.starts_with("ゲームルールを変更した（"));
    assert!(rules_summary.contains(&format!(
        "同化範囲 {} マス → 無制限",
        rules_base.assimilation_max_distance
    )));
    assert!(rules_summary.contains(&format!(
        "包囲陥落 {} Tick → 無効",
        rules_base.encirclement_capture_ticks
    )));
    assert!(rules_summary.contains("開幕日時 1日 00:00 → 6日 20:30"));
    assert!(rules_summary.contains(&format!(
        "独立持出 {}〜{}% → 20〜{}%",
        rules_base.secession_territory_min_pct,
        rules_base.secession_territory_max_pct,
        rules_base.secession_territory_max_pct
    )));
    assert!(rules_summary.contains(&format!(
        "色変更強化しきい値 {} 回 → 無効",
        rules_base.recolor_penalty_threshold
    )));
    assert!(rules_summary.contains(&format!(
        "色変更全体上限 {} 回/秒 → 無制限",
        rules_base.recolor_global_max_per_sec
    )));
    // 変更していない項目は含まれない
    assert!(!rules_summary.contains("最大層数"));
    assert!(!rules_summary.contains("Tick 間隔"));
}

#[tokio::test]
async fn noop_admin_config_updates_do_not_broadcast_events() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    state.cache_admin_session(
        "adm_noop_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_noop_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) AP 設定の無変更保存
    let cur_ap = state.current_ap_config();
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: cur_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "AP設定が無変更のときはブロードキャストしないべきです"
    );

    // 2) コスト設定の無変更保存
    let cur_cost = state.current_cost_config();
    assert_eq!(
        admin_update_cost_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: cur_cost, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "コスト設定が無変更のときはブロードキャストしないべきです"
    );

    // 3) ゲームルールの無変更保存
    let cur_rules = state.current_game_rules();
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(cur_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "ゲームルールが無変更のときはブロードキャストしないべきです"
    );

    // 5) 変更ありの場合はブロードキャストされ、同じ変更値の2回目送信では抑止される
    let mut next_cost = cur_cost;
    let prev_claim_cost = next_cost.claim_cost;
    next_cost.claim_cost += 1;
    assert_eq!(
        admin_update_cost_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: next_cost, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "cost_config_updated");
    assert_eq!(
        ev["summary"],
        format!(
            "コスト設定を変更した（空き地 {} AP → {} AP）",
            prev_claim_cost, next_cost.claim_cost
        )
    );

    assert_eq!(
        admin_update_cost_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(AdminConfigUpdate { config: next_cost, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "変更後と同一値の再送信ではブロードキャストしないべきです"
    );
}

#[tokio::test]
async fn notification_spam_cooldowns_and_pending_request_cap_are_enforced() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // レートリミット回避のため呼び出し元IPを分けるヘルパー
    let addr_for = |idx: u8| -> SocketAddr {
        format!("10.20.0.{}:12345", idx).parse().unwrap()
    };

    let _l_open = insert_test_user(&state.pool, "cd_l_open", "tok_cd_open").await;
    let _l_a = insert_test_user(&state.pool, "cd_l_a", "tok_cd_a").await;
    let _l_b = insert_test_user(&state.pool, "cd_l_b", "tok_cd_b").await;
    let _l_c = insert_test_user(&state.pool, "cd_l_c", "tok_cd_c").await;
    let _l_d = insert_test_user(&state.pool, "cd_l_d", "tok_cd_d").await;
    let _u_spam = insert_test_user(&state.pool, "cd_u_spam", "tok_cd_spam").await;
    let u_mem1 = insert_test_user(&state.pool, "cd_u_mem1", "tok_cd_mem1").await;
    let _u_mem2 = insert_test_user(&state.pool, "cd_u_mem2", "tok_cd_mem2").await;

    let create_and_id = |idx: u8, tok: &'static str, name: &'static str, color: i64| {
        let st = state.clone();
        async move {
            let r = create_faction(
                ConnectInfo(addr_for(idx)),
                State(st.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload { name: name.into(), color_id: color, x: Some(99), y: Some(color), expected_ap_cost: None }),
            )
            .await;
            assert_eq!(r.status(), StatusCode::CREATED);
            sqlx::query_scalar::<_, i64>("SELECT id FROM factions WHERE name = ?")
                .bind(name)
                .fetch_one(&st.pool)
                .await
                .unwrap()
        }
    };

    let fid_open = create_and_id(1, "tok_cd_open", "自由国CD", 1).await;
    let fid_a = create_and_id(2, "tok_cd_a", "許可国A", 2).await;
    let fid_b = create_and_id(3, "tok_cd_b", "許可国B", 3).await;
    let fid_c = create_and_id(4, "tok_cd_c", "許可国C", 4).await;
    let fid_d = create_and_id(5, "tok_cd_d", "許可国D", 5).await;

    for (i, (&fid, tok)) in [
        (&fid_a, "tok_cd_a"),
        (&fid_b, "tok_cd_b"),
        (&fid_c, "tok_cd_c"),
        (&fid_d, "tok_cd_d"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            update_faction_settings(
                ConnectInfo(addr_for(10 + i as u8)),
                State(state.clone()),
                auth_headers(tok),
                Path(fid),
                Json(FactionSettingsPayload {
                    allow_auto_paint: Some(true),
                    allow_member_declare_war: None,
                    allow_member_recolor: None,
                    join_policy: Some(1),
                    color_id: None,
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    // 1) 同時参加申請は最大1件まで（2件目は 400）
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(20)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(23)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 2) 自由参加勢力へ参加（申請論理失効）→ 脱退直後の別勢力参加・申請は可能、同一勢力への再申請のみインターバルで 429
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(24)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(25)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(26)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(27)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(28)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(29)),
            State(state.clone()),
            auth_headers("tok_cd_spam"),
            Path(fid_b),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 3) 停戦却下直後の再提案 429 & 停戦成立後の再戦争→再提案 429
    let (fa, fb) = crate::db::war_pair(fid_a as u16, fid_b as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, '2026-01-01T00:00:00Z')")
        .bind(fa)
        .bind(fb)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(30)),
            State(state.clone()),
            auth_headers("tok_cd_a"),
            Json(CeasefireProposePayload {
                target_faction_id: fid_b,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop1: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
        .bind(fid_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(31)),
            State(state.clone()),
            auth_headers("tok_cd_b"),
            Path(prop1),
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
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(32)),
            State(state.clone()),
            auth_headers("tok_cd_a"),
            Json(CeasefireProposePayload {
                target_faction_id: fid_b,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    // 却下クールダウンのみクリアして停戦成立させ、再戦争後の再提案が 429 になることを確認
    state.ceasefire_reject_cooldown.clear();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(33)),
            State(state.clone()),
            auth_headers("tok_cd_a"),
            Json(CeasefireProposePayload {
                target_faction_id: fid_b,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop2: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
        .bind(fid_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(34)),
            State(state.clone()),
            auth_headers("tok_cd_b"),
            Path(prop2),
            Json(CeasefireRespondPayload {
                accept: true,
                expected_proposal_id: None,
                expected_terms_version: None,
                terms_display_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE membership_clock SET ticks=ticks+29").execute(&state.pool).await.unwrap();
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, '2026-01-01T00:00:00Z')")
        .bind(fa)
        .bind(fb)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(35)),
            State(state.clone()),
            auth_headers("tok_cd_b"),
            Json(CeasefireProposePayload {
                target_faction_id: fid_a,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    // 4) 非カラー勢力設定・役職変更の連続変更 429 & No-op は 200
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(40)),
            State(state.clone()),
            auth_headers("tok_cd_a"),
            Path(fid_a),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    // No-op（変更なし）は 200 のまま
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(41)),
            State(state.clone()),
            auth_headers("tok_cd_a"),
            Path(fid_a),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(true),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: Some(1),
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // メンバー参加後の役職変更クールダウン検証
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(42)),
            State(state.clone()),
            auth_headers("tok_cd_mem1"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(43)),
            State(state.clone()),
            auth_headers("tok_cd_mem2"),
            Path(fid_open),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(44)),
            State(state.clone()),
            auth_headers("tok_cd_open"),
            Path((fid_open, u_mem1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // No-op は 200
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(45)),
            State(state.clone()),
            auth_headers("tok_cd_open"),
            Path((fid_open, u_mem1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 連続の実質変更は 429
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(46)),
            State(state.clone()),
            auth_headers("tok_cd_open"),
            Path((fid_open, u_mem1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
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
async fn overseas_assimilation_max_distance_admin_validation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    // 管理者 API バリデーション（0 / 1000 は許可、1001 は 400）
    state.cache_admin_session(
        "adm_overseas_dist_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_overseas_dist_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let mut invalid_rules = crate::board::GameRulesConfig::default();
    invalid_rules.overseas_assimilation_max_distance = 1001;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(invalid_rules),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let mut unlimited_rules = crate::board::GameRulesConfig::default();
    unlimited_rules.overseas_assimilation_max_distance = 0;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(unlimited_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().overseas_assimilation_max_distance, 0);

    let mut max_rules = crate::board::GameRulesConfig::default();
    max_rules.overseas_assimilation_max_distance = 1000;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(max_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(state.current_game_rules().overseas_assimilation_max_distance, 1000);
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
        Json(CessionRespondPayload { accept: true, expire_if_empty: false, confirmation_token: None }),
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
async fn rules_config_change_clamps_and_clears_existing_cooldowns() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "clamp_u1", "tok_clamp_u1").await;
    let _u_l = insert_test_user(&state.pool, "clamp_l", "tok_clamp_l").await;
    let addr_for = |last: u8| -> SocketAddr {
        format!("10.35.0.{}:12345", last).parse().unwrap()
    };

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(1)),
            State(state.clone()),
            auth_headers("tok_clamp_l"),
            Json(CreateFactionPayload {
                name: "クランプ対象国".into(),
                color_id: 13,
                x: Some(18),
                y: Some(18),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 =
        sqlx::query_scalar("SELECT id FROM factions WHERE name = 'クランプ対象国'")
            .fetch_one(&state.pool)
            .await
            .unwrap();

    sqlx::query(
        "INSERT INTO faction_create_cooldowns (season_id, user_id, remaining_ticks) VALUES (1, ?, 10)",
    )
    .bind(u1)
    .execute(&state.pool)
    .await
    .unwrap();
    let join_exp = Utc::now().timestamp() + 3600;
    sqlx::query(
        "INSERT INTO faction_join_request_cooldowns (season_id, faction_id, user_id, expires_at_unix) VALUES (1, ?, ?, ?)",
    )
    .bind(fid)
    .bind(u1)
    .bind(join_exp)
    .execute(&state.pool)
    .await
    .unwrap();

    // 上限短縮 (3 Tick) -> 勢力設立インターバルの既存残数は 3 にクランプされ、参加申請禁止期限（固定60分）は影響を受けない
    let mut short_rules = state.current_game_rules();
    short_rules.faction_create_cooldown_ticks = 3;
    apply_rules_config_change_at(&state, short_rules, Utc::now())
        .await
        .unwrap();

    let rem_create: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM faction_create_cooldowns WHERE season_id = 1 AND user_id = ?",
    )
    .bind(u1)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let rem_req_exp: i64 = sqlx::query_scalar(
        "SELECT expires_at_unix FROM faction_join_request_cooldowns WHERE season_id = 1 AND faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(u1)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_create, 3);
    assert_eq!(rem_req_exp, join_exp);

    // 0 Tick（無効化）-> 勢力設立インターバルの既存レコードは削除される（参加申請禁止は維持）
    let mut zero_rules = short_rules;
    zero_rules.faction_create_cooldown_ticks = 0;
    apply_rules_config_change_at(&state, zero_rules, Utc::now())
        .await
        .unwrap();

    let cnt_create: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_create_cooldowns WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let cnt_req: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE season_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cnt_create, 0);
    assert_eq!(cnt_req, 1);
}

#[tokio::test]
async fn unsubscribe_push_matches_normalized_uppercase_and_default_443_endpoint() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'push_norm_u', 'h', 30, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?))",
    )
    .bind(hash_session_token("tok_push_norm"))
    .bind(&now)
    .bind(&exp)
    .execute(&state.pool)
    .await
    .unwrap();

    let secret = p256::SecretKey::random(&mut p256::elliptic_curve::rand_core::OsRng);
    use p256::elliptic_curve::sec1::ToEncodedPoint;
    use base64::Engine;
    let p256dh = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(secret.public_key().to_encoded_point(false).as_bytes());
    let auth = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 16]);
    let raw_endpoint = "https://FCM.GoogleApis.COM:443/fcm/send/abc";

    let sub_resp = subscribe_push(
        ConnectInfo("198.51.100.88:12345".parse().unwrap()),
        State(state.clone()),
        logout_headers("tok_push_norm"),
        Json(PushSubscribePayload {
            endpoint: raw_endpoint.into(),
            p256dh,
            auth,
        }),
    )
    .await;
    assert_eq!(sub_resp.status(), StatusCode::OK);

    let unsub_resp = unsubscribe_push(
        ConnectInfo("198.51.100.88:12345".parse().unwrap()),
        State(state.clone()),
        logout_headers("tok_push_norm"),
        Json(PushUnsubscribePayload {
            endpoint: raw_endpoint.into(),
        }),
    )
    .await;
    assert_eq!(unsub_resp.status(), StatusCode::OK);

    let cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM push_subscriptions WHERE user_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(cnt, 0, "大文字ホスト・:443 付きエンドポイントでも確実に解除されるべきです");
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
async fn cancelling_http_mutation_future_does_not_abort_commit_and_board_sync() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _uid = insert_test_user(&state.pool, "cancel_founder", "tok_cancel").await;

    // action_mutex を事前に握ってハンドラ Future をロック待ち中に強制キャンセルする
    let held_guard = state.action_mutex.lock().await;
    let client_ip: SocketAddr = "198.51.100.88:12345".parse().unwrap();
    let req_fut = create_faction(
        ConnectInfo(client_ip),
        State(Arc::clone(&state)),
        auth_headers("tok_cancel"),
        Json(CreateFactionPayload {
            name: "Uncancelled".into(),
            color_id: 5,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    );
    tokio::select! {
        _ = req_fut => panic!("action_mutex 保持中はハンドラが完了しないはずです"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(20)) => {}
    }
    // ロック解放後、デタッチされたタスクが DB コミットとインメモリ盤面同期を最後まで完走する
    drop(held_guard);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let db_faction: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM factions WHERE name = 'Uncancelled'")
            .fetch_optional(&state.pool)
            .await
            .unwrap();
    assert!(db_faction.is_some(), "DB に勢力が作成されているべきです");
    let fid = db_faction.unwrap().0 as u16;
    let board = state.board.read();
    let cell = board.cells[board.idx(10, 10)];
    assert_eq!(cell.faction_id, fid, "インメモリ盤面も DB と一致して更新されるべきです");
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

    // 包囲陥落のみ無効・包囲攻撃ボーナス有効時: required_ticks=0, ticks=0 で包囲判定を返す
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

#[tokio::test]
async fn get_board_encirclement_returns_sparse_cells_and_caches_until_invalidated() {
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
            entity_generation: None,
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

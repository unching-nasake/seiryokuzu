use super::*;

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
        Json(AdminImpersonatePayload { user_id: uid, entity_generation: None, for_bot: false }),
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
                "AP設定変更（初期 {} AP → {} AP / 毎T補充 {}〜{} AP → {}〜{} AP / 終盤ブースト発動ライン 残り{}% → 無効 / 終盤ブースト倍率 ×{} → ×3.5）",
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
                "コスト設定変更（敵地 ×{} → ×1.5 / 中核距離閾値 {}マス → 20マス / 包囲攻撃ボーナス -{}% → 無効）",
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
    assert!(rules_summary.starts_with("ルール変更（"));
    assert!(rules_summary.contains(&format!(
        "同化範囲 {} マス → 無制限",
        rules_base.assimilation_max_distance
    )));
    assert!(rules_summary.contains(&format!(
        "包囲陥落 {}T → 無効",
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
            "コスト設定変更（空き地 {} AP → {} AP）",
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
                    expected_join_policy: None,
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
                expected_war: Some((None, "2026-01-01T00:00:00Z".into())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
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
                expected_war: Some((None, "2026-01-01T00:00:00Z".into())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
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
                expected_war: Some((None, "2026-01-01T00:00:00Z".into())),
                target_faction_id: fid_b,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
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
                expected_war: Some((None, "2026-01-01T00:00:00Z".into())),
                target_faction_id: fid_a,
                terms: Vec::new(),
                terms_display_version: None, counter_proposal_id: None,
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
                expected_join_policy: None,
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
                expected_join_policy: None,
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

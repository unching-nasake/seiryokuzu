use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

#[tokio::test]
async fn migrate_schema_v39_rejects_only_stale_converted_fields() {
    let pool = init_memory_db().await.unwrap();
    let state = Arc::new(AppState::new(test_config(), pool,
        Board::from_terrain(50, 50, &vec![1; 2500]), MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr = SocketAddr::from(([127, 0, 0, 32], 10000));
    for token in ["legacy", "reserved"] {
        insert_test_user(&state.pool, token, token).await;
    }
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(1,1,'A',1,1,'x')",
        "INSERT INTO faction_members(faction_id,user_id,joined_at) SELECT 1,id,'x' FROM users",
        r#"UPDATE users SET faction_id=1, auto_paint_reserve_ap=45,
           auto_paint_ap_mode=CASE username WHEN 'legacy' THEN 'ratio' ELSE 'reserve' END,
           auto_paint_versions='{"version":7,"target_layers":3,"reserve_ap":5,"membership_reset":true}'"#,
        "PRAGMA user_version=38",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    crate::db::migrate_test_db(&state.pool).await.unwrap();
    let patch = |token, version, reserve_ap, target_layers| update_auto_paint(
        ConnectInfo(addr), State(state.clone()), auth_headers(token),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1), base_version: Some(version), reserve_ap, target_layers,
            ..Default::default()
        }),
    );
    let versions: String = sqlx::query_scalar("SELECT auto_paint_versions FROM users WHERE username='legacy'")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&versions).unwrap(), serde_json::json!({
        "version":8,"ap_mode":8,"reserve_ap":8,"target_layers":3,"membership_reset":true
    }));
    assert_eq!(patch("legacy", 7, Some(0), None).await.status(), StatusCode::CONFLICT);
    assert_eq!(patch("legacy", 7, None, Some(2)).await.status(), StatusCode::OK);
    for (token, version, amount) in [("legacy", 9, 100), ("reserved", 7, 45)] {
        let me = body_2000_check(get_me(ConnectInfo(addr), State(state.clone()), auth_headers(token)).await).await;
        assert_eq!(me["auto_paint_version"], version);
        assert_eq!(me["auto_paint_reserve_ap"], amount);
        let saved = patch(token, version, Some(0), None).await;
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(body_2000_check(saved).await["auto_paint_reserve_ap"], 0);
    }
}

#[tokio::test]
async fn update_auto_paint_targeted_normalizes_and_validates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid = insert_test_user(&state.pool, "ap_cfg_u", "tok_ap_cfg").await;
    let addr = SocketAddr::from(([127, 0, 0, 30], 10000));
    let create_res = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(CreateFactionPayload { name: "範囲設定国".into(), color_id: 3, x: Some(99), y: Some(3), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);

    // 1. targeted モードでターゲット空のまま enabled=true は 400
    let empty_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(3),
            targets: Some(crate::board::AutoPaintTargets::default().into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(empty_res.status(), StatusCode::BAD_REQUEST);

    // 2. 盤面外座標は 400
    let oob_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(3),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![crate::board::AutoPaintRect {
                    x1: 0,
                    y1: 0,
                    x2: 100,
                    y2: 10,
                    color_id: None,
                }],
                cells: vec![],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(oob_res.status(), StatusCode::BAD_REQUEST);

    // 3. target_layers = 30 は受理され、target_layers > 30 は 400
    let ok_max_layer_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(crate::board::MAX_LAYERS_LIMIT),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(ok_max_layer_res.status(), StatusCode::OK);

    let bad_layer_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(crate::board::MAX_LAYERS_LIMIT + 1),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(bad_layer_res.status(), StatusCode::BAD_REQUEST);

    // 3b. color_id = 255 (パレット最大値) は受理される
    let ok_color_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(1),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![],
                cells: vec![crate::board::AutoPaintCell {
                    x: 5,
                    y: 5,
                    color_id: Some(255),
                }],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(ok_color_res.status(), StatusCode::OK);

    // 3c. reserve_ap > MAX_AUTO_PAINT_RESERVE_AP (9,999) は 400 で正しい上限値が返る
    let bad_reserve_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: Some(crate::board::AutoPaintApMode::Reserve),
            reserve_ap: Some(crate::board::MAX_AUTO_PAINT_RESERVE_AP + 1),
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(bad_reserve_res.status(), StatusCode::BAD_REQUEST);
    let bad_reserve_body = axum::body::to_bytes(bad_reserve_res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let bad_reserve_json: serde_json::Value =
        serde_json::from_slice(&bad_reserve_body).unwrap();
    assert!(
        bad_reserve_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("9999"),
        "エラー文言に上限 9999 が含まれるべきです: {:?}",
        bad_reserve_json
    );

    // 4. 逆順矩形・重複座標（後優先上書き）・個別色指定が正しく保存され get_me で取得できること
    let ok_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(75),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(4),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![
                    crate::board::AutoPaintRect {
                        x1: 20,
                        y1: 30,
                        x2: 10,
                        y2: 15,
                        color_id: Some(12),
                    },
                    crate::board::AutoPaintRect {
                        x1: 10,
                        y1: 15,
                        x2: 20,
                        y2: 30,
                        color_id: Some(33),
                    },
                ],
                cells: vec![
                    crate::board::AutoPaintCell {
                        x: 5,
                        y: 5,
                        color_id: Some(10),
                    },
                    crate::board::AutoPaintCell {
                        x: 5,
                        y: 5,
                        color_id: Some(42),
                    },
                    crate::board::AutoPaintCell { x: 8, y: 9, color_id: None },
                ],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(ok_res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["auto_paint_enabled"], true);
    assert_eq!(json["auto_paint_pct"], 75);
    assert_eq!(json["auto_paint_mode"], "targeted");
    assert_eq!(json["auto_paint_target_layers"], 4);
    assert_eq!(json["auto_paint_targets"]["rects"].as_array().unwrap().len(), 1);
    assert_eq!(json["auto_paint_targets"]["rects"][0]["x1"], 10);
    assert_eq!(json["auto_paint_targets"]["rects"][0]["y1"], 15);
    assert_eq!(json["auto_paint_targets"]["rects"][0]["x2"], 20);
    assert_eq!(json["auto_paint_targets"]["rects"][0]["y2"], 30);
    assert_eq!(json["auto_paint_targets"]["rects"][0]["color_id"], 33);
    assert_eq!(json["auto_paint_targets"]["cells"].as_array().unwrap().len(), 2);
    assert_eq!(json["auto_paint_targets"]["cells"][0]["x"], 5);
    assert_eq!(json["auto_paint_targets"]["cells"][0]["y"], 5);
    assert_eq!(json["auto_paint_targets"]["cells"][0]["color_id"], 42);
    assert_eq!(json["auto_paint_targets"]["cells"][1]["x"], 8);
    assert_eq!(json["auto_paint_targets"]["cells"][1]["y"], 9);

    let me_res = get_me(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
    )
    .await;
    assert_eq!(me_res.status(), StatusCode::OK);
    let me_body = axum::body::to_bytes(me_res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let me_json: serde_json::Value = serde_json::from_slice(&me_body).unwrap();
    assert_eq!(me_json["id"], uid);
    assert_eq!(me_json["auto_paint_mode"], "targeted");
    assert_eq!(me_json["auto_paint_target_layers"], 4);
    assert_eq!(me_json["auto_paint_targets"]["rects"].as_array().unwrap().len(), 1);
    assert_eq!(me_json["auto_paint_targets"]["rects"][0]["color_id"], 33);
    assert_eq!(me_json["auto_paint_targets"]["cells"].as_array().unwrap().len(), 2);
    assert_eq!(me_json["auto_paint_targets"]["cells"][0]["color_id"], 42);

    // 5. 矩形範囲の合計面積が MAX_AUTO_PAINT_TOTAL_CELLS (50,000) を超える場合は 400
    let too_large_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_cfg"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(1),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![
                    crate::board::AutoPaintRect {
                        x1: 0,
                        y1: 0,
                        x2: 99,
                        y2: 299,
                        color_id: None,
                    },
                    crate::board::AutoPaintRect {
                        x1: 0,
                        y1: 0,
                        x2: 99,
                        y2: 299,
                        color_id: Some(1),
                    },
                ],
                cells: vec![],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    // 同一盤面100x100では範囲外エラーになるため、大きな盤面でも50,000超過を検証する
    assert_eq!(too_large_res.status(), StatusCode::BAD_REQUEST);

    let mut large_targets = crate::board::AutoPaintTargets {
        alliance_support: None,
        rects: vec![
            crate::board::AutoPaintRect {
                x1: 0,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
            crate::board::AutoPaintRect {
                x1: 1,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
            crate::board::AutoPaintRect {
                x1: 2,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
            crate::board::AutoPaintRect {
                x1: 3,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
            crate::board::AutoPaintRect {
                x1: 4,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
            crate::board::AutoPaintRect {
                x1: 5,
                y1: 0,
                x2: 99,
                y2: 99,
                color_id: None,
            },
        ],
        cells: vec![],
    };
    let err = large_targets
        .normalize_and_validate(100, 100)
        .expect_err("合計面積50,000超過は拒否されるべきです");
    assert!(err.contains("合計面積"));
}

#[tokio::test]
async fn faction_leave_kick_delete_reset_auto_paint_and_unaffiliated_cannot_enable() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_leader = insert_test_user(&state.pool, "ap_rst_l", "tok_ap_rst_l").await;
    let u_leave = insert_test_user(&state.pool, "ap_rst_leave", "tok_ap_rst_leave").await;
    let u_kick = insert_test_user(&state.pool, "ap_rst_kick", "tok_ap_rst_kick").await;

    let addr = SocketAddr::from(([127, 0, 0, 31], 10000));

    // 1. 未所属ユーザーが auto_paint を有効化しようとすると 400 Bad Request
    let unaff_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_rst_leave"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(0),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(unaff_res.status(), StatusCode::BAD_REQUEST);

    // 勢力作成し、3人とも所属・範囲指定ON設定を保存する
    let create_res = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_rst_l"),
        Json(CreateFactionPayload { name: "自動塗りリセット国".into(), color_id: 6, x: Some(99), y: Some(6), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '自動塗りリセット国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for tok in ["tok_ap_rst_leave", "tok_ap_rst_kick"] {
        let jr = join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(tok),
            Path(fid),
        )
        .await;
        assert_eq!(jr.status(), StatusCode::OK);
    }

    let targeted_payload = |x: u16| AutoPaintConfigPayload {
        enabled: Some(true),
        pct: Some(75),
        ap_mode: Some(crate::board::AutoPaintApMode::Reserve),
        reserve_ap: Some(40),
        mode: Some(crate::board::AutoPaintMode::Targeted),
        target_layers: Some(3),
        targets: Some((crate::board::AutoPaintTargets {
            alliance_support: None,
            rects: vec![],
            cells: vec![crate::board::AutoPaintCell {
                x,
                y: 10,
                color_id: Some(9),
            }],
        }).into()),
        strategy: None,
        strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
    };

    for (i, tok) in ["tok_ap_rst_l", "tok_ap_rst_leave", "tok_ap_rst_kick"]
        .into_iter()
        .enumerate()
    {
        let r = update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(tok),
            Json(targeted_payload(10 + i as u16)),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    // 2. leave_faction で auto_paint_enabled / mode / targets がリセット（pct / target_layers は保持）
    let leave_res = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_rst_leave"),
        Path(fid),
    )
    .await;
    assert_eq!(leave_res.status(), StatusCode::OK);

    // 3. kick_member で auto_paint_enabled / mode / targets がリセット
    let kick_res = kick_member(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_rst_l"),
        Path(fid),
        kick_payload(&state.pool, fid, u_kick).await,
    )
    .await;
    assert_eq!(kick_res.status(), StatusCode::OK);

    // 4. admin_delete_faction で残存メンバー（勢力主）もリセット
    let now = Utc::now().to_rfc3339();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_ap_rst"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ap_rst"));
    let del_payload = delete_faction_payload(&state, fid).await;
    let del_res = admin_delete_faction(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers,
        Path(fid),
        del_payload,
    )
    .await;
    assert_eq!(del_res.status(), StatusCode::OK);

    for uid in [u_leader, u_leave, u_kick] {
        let row = sqlx::query(
            "SELECT faction_id, auto_paint_enabled, auto_paint_pct, auto_paint_ap_mode, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets FROM users WHERE id = ?",
        )
        .bind(uid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(row.get::<i64, _>("faction_id"), 0);
        assert_eq!(row.get::<i64, _>("auto_paint_enabled"), 0);
        assert_eq!(row.get::<i64, _>("auto_paint_pct"), 75);
        assert_eq!(row.get::<String, _>("auto_paint_ap_mode"), "reserve");
        assert_eq!(row.get::<i64, _>("auto_paint_reserve_ap"), 40);
        assert_eq!(row.get::<String, _>("auto_paint_mode"), "all");
        assert_eq!(row.get::<i64, _>("auto_paint_target_layers"), 3);
        assert_eq!(row.get::<String, _>("auto_paint_targets"), "{}");
    }
}

#[tokio::test]
async fn update_auto_paint_ap_mode_pct_steps_and_reserve_validation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _uid = insert_test_user(&state.pool, "ap_mode_u", "tok_ap_mode").await;
    let addr = SocketAddr::from(([127, 0, 0, 32], 10000));
    let create_res = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_mode"),
        Json(CreateFactionPayload {
            name: "消費方式テスト国".into(),
            color_id: 4,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);

    // 1. 4段階以外の pct (0, 1, 30, 80, 101) は 400
    for bad_pct in [0i64, 1, 30, 80, 101] {
        let res = update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ap_mode"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(bad_pct),
                ap_mode: Some(crate::board::AutoPaintApMode::Ratio),
                reserve_ap: Some(50),
                mode: None,
                target_layers: None,
                targets: None,
                strategy: None,
                strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "pct={}", bad_pct);
    }

    // 2. reserve_ap が負数または上限超過は 400
    for bad_reserve in [-1i64, crate::board::MAX_AUTO_PAINT_RESERVE_AP + 1] {
        let res = update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ap_mode"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: Some(crate::board::AutoPaintApMode::Reserve),
                reserve_ap: Some(bad_reserve),
                mode: None,
                target_layers: None,
                targets: None,
                strategy: None,
                strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "reserve={}", bad_reserve);
    }

    // 3. Reserve モード + 60AP 温存の保存と get_me 反映
    let res_reserve = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_mode"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(25),
            ap_mode: Some(crate::board::AutoPaintApMode::Reserve),
            reserve_ap: Some(60),
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(0),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(res_reserve.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res_reserve.into_body(), 1024 * 64)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["auto_paint_pct"], 25);
    assert_eq!(json["auto_paint_ap_mode"], "reserve");
    assert_eq!(json["auto_paint_reserve_ap"], 60);

    let me_res = get_me(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_mode"),
    )
    .await;
    let me_body = axum::body::to_bytes(me_res.into_body(), 1024 * 64)
        .await
        .unwrap();
    let me_json: serde_json::Value = serde_json::from_slice(&me_body).unwrap();
    assert_eq!(me_json["auto_paint_pct"], 25);
    assert_eq!(me_json["auto_paint_ap_mode"], "reserve");
    assert_eq!(me_json["auto_paint_reserve_ap"], 60);

    // 4. 旧端末から割合指定が届いても温存60 APを維持する
    let res_ratio = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_mode"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(100),
            ap_mode: Some(crate::board::AutoPaintApMode::Ratio),
            reserve_ap: None,
            mode: None,
            target_layers: None,
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(res_ratio.status(), StatusCode::OK);
    let ratio_body = axum::body::to_bytes(res_ratio.into_body(), 1024 * 64)
        .await
        .unwrap();
    let ratio_json: serde_json::Value = serde_json::from_slice(&ratio_body).unwrap();
    assert_eq!(ratio_json["auto_paint_pct"], 100);
    assert_eq!(ratio_json["auto_paint_ap_mode"], "reserve");
    assert_eq!(ratio_json["auto_paint_reserve_ap"], 60);
}

#[tokio::test]
async fn update_auto_paint_ap_mode_ignores_hidden_ratio_reserve() {
    let pool = init_memory_db().await.unwrap();
    let state = Arc::new(AppState::new(test_config(), pool,
        Board::from_terrain(50, 50, &vec![1; 2500]), MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr = SocketAddr::from(([127, 0, 0, 32], 10000));
    insert_test_user(&state.pool, "ap_mode_u", "tok_ap_mode").await;
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(1,1,'A',1,1,'x')",
        "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'x')",
        "UPDATE users SET faction_id=1, auto_paint_reserve_ap=60",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    // 旧端末が非表示の0を添えても、版の有無にかかわらず温存額とその版を維持する。
    let mut version = 0;
    let before = version;
    for with_version in [false, true] {
        let res = update_auto_paint(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ap_mode"),
            Json(AutoPaintConfigPayload {
                expected_faction_id: Some(1), base_version: with_version.then_some(version),
                ap_mode: Some(crate::board::AutoPaintApMode::Ratio), pct: Some(25),
                reserve_ap: Some(0), ..Default::default()
            })).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_2000_check(res).await;
        assert_eq!(body["auto_paint_reserve_ap"], 60);
        version = body["auto_paint_version"].as_u64().unwrap();
    }
    for (ap_mode, amount, base) in [
        (None, 0, before),
        (None, 60, version + 1),
        (Some(crate::board::AutoPaintApMode::Reserve), 0, version + 2),
    ] {
        let res = update_auto_paint(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ap_mode"),
            Json(AutoPaintConfigPayload {
                expected_faction_id: Some(1), base_version: Some(base), ap_mode,
                reserve_ap: Some(amount), ..Default::default()
            })).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_2000_check(res).await["auto_paint_reserve_ap"], amount);
    }
}

#[tokio::test]
async fn update_auto_paint_broadcasts_sync_event_to_all_user_ws_connections() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_a = insert_test_user(&state.pool, "ap_sync_a", "tok_ap_sync_a").await;
    let uid_other = insert_test_user(&state.pool, "ap_sync_b", "tok_ap_sync_b").await;
    let addr = SocketAddr::from(([127, 0, 0, 55], 10000));

    // 勢力を設立して自動塗りを有効化できる状態にする
    let create_res = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_sync_a"),
        Json(CreateFactionPayload {
            name: "同期テスト国".into(),
            color_id: 5,
            x: Some(10),
            y: Some(10),
            expected_ap_cost: None,
        }),
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);

    // 同一ユーザーの2接続 + 他ユーザーの1接続を登録
    let (tx_a1, mut rx_a1) = tokio::sync::mpsc::channel(16);
    let (tx_a2, mut rx_a2) = tokio::sync::mpsc::channel(16);
    let (tx_other, mut rx_other) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(uid_a, "tok_ap_sync_a".to_string(), tx_a1);
    state.register_ws_user_sender(uid_a, "tok_ap_sync_a".to_string(), tx_a2);
    state.register_ws_user_sender(uid_other, "tok_ap_sync_b".to_string(), tx_other);
    while rx_a1.try_recv().is_ok() {}
    while rx_a2.try_recv().is_ok() {}
    while rx_other.try_recv().is_ok() {}

    // 1) 有効な X-Seiryokuzu-Client-Id 付きで更新 -> 同一ユーザー全接続へ auto_paint_updated が届く
    let mut headers_ok = auth_headers("tok_ap_sync_a");
    headers_ok.insert("x-seiryokuzu-client-id", HeaderValue::from_static("tab-device-a"));
    let ok_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        headers_ok,
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(75),
            ap_mode: Some(crate::board::AutoPaintApMode::Reserve),
            reserve_ap: Some(40),
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(3),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![crate::board::AutoPaintRect {
                    x1: 1,
                    y1: 2,
                    x2: 4,
                    y2: 5,
                    color_id: Some(12),
                }],
                cells: vec![crate::board::AutoPaintCell {
                    x: 6,
                    y: 7,
                    color_id: None,
                }],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);

    for rx in [&mut rx_a1, &mut rx_a2] {
        let frame = rx.try_recv().expect("auto_paint_updated が全接続に届くべきです");
        assert_eq!(frame[0], crate::protocol::OP_SERVER_EVENT_JSON);
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        assert_eq!(ev["type"], "auto_paint_updated");
        assert_eq!(ev["auto_paint_enabled"], true);
        assert_eq!(ev["auto_paint_pct"], 75);
        assert_eq!(ev["auto_paint_ap_mode"], "reserve");
        assert_eq!(ev["auto_paint_reserve_ap"], 40);
        assert_eq!(ev["auto_paint_mode"], "targeted");
        assert_eq!(ev["auto_paint_target_layers"], 3);
        assert_eq!(ev["auto_paint_targets"]["rects"].as_array().unwrap().len(), 1);
        assert_eq!(ev["auto_paint_targets"]["cells"].as_array().unwrap().len(), 1);
        assert_eq!(ev["auto_paint_strategy"], "default");
        assert_eq!(ev["auto_paint_strategy_faction_id"], 0);
        assert_eq!(ev["source_client_id"], "tab-device-a");
    }
    assert!(rx_other.try_recv().is_err(), "他ユーザーには配信されないべきです");

    // 2) 不正な X-Seiryokuzu-Client-Id（空白・不正記号・長さ超過）でも 200 成功し source_client_id は省略される
    for bad_cid in ["bad client id!", &"a".repeat(65)] {
        let mut headers_bad = auth_headers("tok_ap_sync_a");
        headers_bad.insert("x-seiryokuzu-client-id", HeaderValue::from_str(bad_cid).unwrap());
        let res = update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            headers_bad,
            Json(AutoPaintConfigPayload {
                enabled: Some(false),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: None,
                target_layers: None,
                targets: None,
                strategy: None,
                strategy_faction_id: None,
            expected_faction_id: Some(1),
            field_versions: Default::default(),
            base_version: None,
            }),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let frame = rx_a1.try_recv().expect("不正ヘッダーでもWS配信は行われるべきです");
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        assert_eq!(ev["type"], "auto_paint_updated");
        assert_eq!(ev["auto_paint_enabled"], false);
        assert!(ev.get("source_client_id").is_none());
        let _ = rx_a2.try_recv().unwrap();
    }
}

#[test]
fn auto_paint_cells_require_objects() {
    use crate::board::AutoPaintCell;
    for json in ["[8,9]", "[8,9,1]"] {
        assert!(serde_json::from_str::<AutoPaintCell>(json).is_err());
    }
    let cell: AutoPaintCell = serde_json::from_str(r#"{"x":8,"y":9}"#).unwrap();
    assert_eq!(cell, AutoPaintCell { x: 8, y: 9, color_id: None });
}

#[tokio::test]
async fn update_auto_paint_rejects_stale_expected_faction_after_transfer() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_a = insert_test_user(&state.pool, "ap_tr_a", "tok_ap_tr_a").await;
    let uid_b = insert_test_user(&state.pool, "ap_tr_b", "tok_ap_tr_b").await;
    let addr_a: SocketAddr = "198.51.100.61:12345".parse().unwrap();
    let addr_b: SocketAddr = "198.51.100.62:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ap_tr_a"),
            Json(CreateFactionPayload { name: "旧所属国".into(), color_id: 2, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_ap_tr_b"),
            Json(CreateFactionPayload { name: "移籍先国".into(), color_id: 3, x: Some(30), y: Some(30), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(uid_a).fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(uid_b).fetch_one(&state.pool).await.unwrap();

    // 併合等で uid_a が fid_b に移籍し、自動塗り設定が初期化された状態を作る
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::annex_faction_in_tx(&mut tx, state.current_season_id(), fid_a, fid_b).await.unwrap();
        tx.commit().await.unwrap();
    }

    // 遅れて届いた旧勢力 (fid_a) 基準・あるいは期待所属なしの保存要求は 409 で拒否され、初期化状態が維持されること
    for stale_expected in [Some(fid_a), None] {
        let resp = update_auto_paint(
            ConnectInfo(addr_a),
            State(state.clone()),
            auth_headers("tok_ap_tr_a"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(75),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::Targeted),
                target_layers: Some(2),
                targets: Some(crate::board::AutoPaintTargets {
                    alliance_support: None,
                    rects: vec![],
                    cells: vec![crate::board::AutoPaintCell { x: 10, y: 10, color_id: None }],
                }.into()),
                strategy: None,
                strategy_faction_id: None,
                field_versions: Default::default(),
                base_version: None,
                expected_faction_id: stale_expected,
            }),
        ).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let (en, mode, targets): (i64, String, String) = sqlx::query_as(
            "SELECT auto_paint_enabled, auto_paint_mode, auto_paint_targets FROM users WHERE id = ?",
        ).bind(uid_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!((en, mode.as_str(), targets.as_str()), (0, "all", "{}"));
    }

    // 再同期後に現所属 (fid_b) と最新の auto_paint_version を渡せば通常どおり保存できること
    let me_resp = get_me(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ap_tr_a"),
    ).await;
    let me_json = body_2000_check(me_resp).await;
    let current_ver = me_json["auto_paint_version"].as_u64().unwrap();
    let ok_resp = update_auto_paint(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_ap_tr_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: None,
            strategy_faction_id: None,
            field_versions: Default::default(),
            base_version: Some(current_ver),
            expected_faction_id: Some(fid_b),
        }),
    ).await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let en_after: i64 = sqlx::query_scalar("SELECT auto_paint_enabled FROM users WHERE id = ?")
        .bind(uid_a).fetch_one(&state.pool).await.unwrap();
    assert_eq!(en_after, 1);
}

#[tokio::test]
async fn real_router_accepts_tuple_and_object_cells_up_to_2000_and_off_under_64kib_limit() {
    use axum::body::Body;
    use axum::http::{Method, Request};
    use tower::ServiceExt;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let sid = state.current_season_id();
    let uid = insert_test_user(&state.pool, "ap_router_u", "tok_ap_router").await;
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at) VALUES (1, ?, 'F1', 1, ?, 1, ?)")
        .bind(sid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let app = crate::runtime::router::build_app_router(state.clone());

    let post_auto_paint = |body: String| {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/auto_paint")
            .header("content-type", "application/json")
            .header("authorization", "Bearer tok_ap_router")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .body(Body::from(body))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 91], 10000))));
        req
    };

    // 1. 個別マス1件（色なしタプル [x, y]・色ありタプル [x, y, c]・既存オブジェクトの混在）を受理し、HTTP出力はオブジェクト形式を維持する
    let single_body = serde_json::json!({
        "expected_faction_id": 1, "enabled": true,
        "pct": 50,
        "mode": "targeted",
        "targets": {
            "rects": [],
            "cells": [[5, 6], [7, 8, 3], { "x": 9, "y": 10, "color_id": 2 }]
        }
    })
    .to_string();
    let res = app.clone().oneshot(post_auto_paint(single_body)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json = body_2000_check(res).await;
    assert_eq!(json["auto_paint_enabled"], true);
    assert_eq!(json["auto_paint_targets"]["cells"][0], serde_json::json!({"x": 5, "y": 6}));
    assert_eq!(json["auto_paint_targets"]["cells"][1], serde_json::json!({"x": 7, "y": 8, "color_id": 3}));
    assert_eq!(json["auto_paint_targets"]["cells"][2], serde_json::json!({"x": 9, "y": 10, "color_id": 2}));

    // 2. 上限2,000件の色ありタプル配列が 64 KiB 制限内で受理される
    let mut cells_2000 = Vec::with_capacity(2000);
    for i in 0..2000usize {
        let x = (i % 50) as u16;
        let y = (i / 50) as u16;
        cells_2000.push(serde_json::json!([x, y, (i % 16) as u8]));
    }
    let body_2000 = serde_json::json!({
        "expected_faction_id": 1, "enabled": true,
        "mode": "targeted",
        "targets": { "rects": [], "cells": cells_2000 }
    })
    .to_string();
    assert!(body_2000.len() < 64 * 1024, "2,000件タプル入力は64 KiB未満であるべき");
    let res = app.clone().oneshot(post_auto_paint(body_2000)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json = body_2000_check(res).await;
    assert_eq!(json["auto_paint_targets"]["cells"].as_array().unwrap().len(), 2000);
    assert!(json["auto_paint_targets"]["cells"][0].is_object());

    // 3. OFF 専用操作（enabled: false のみ）で他設定（pct / mode / targets）を維持したまま OFF にできる
    let off_body = serde_json::json!({ "expected_faction_id": 1, "enabled": false }).to_string();
    let res = app.clone().oneshot(post_auto_paint(off_body)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let json = body_2000_check(res).await;
    assert_eq!(json["auto_paint_enabled"], false);
    assert_eq!(json["auto_paint_pct"], 50);
    assert_eq!(json["auto_paint_mode"], "targeted");
    assert_eq!(json["auto_paint_targets"]["cells"].as_array().unwrap().len(), 2000);
}

async fn body_2000_check(res: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn update_auto_paint_partial_merge_and_same_field_version_conflict() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr = SocketAddr::from(([127, 0, 0, 92], 10000));
    let now = Utc::now().to_rfc3339();
    let sid = state.current_season_id();
    let uid = insert_test_user(&state.pool, "ap_ver_u", "tok_ap_ver").await;
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at) VALUES (1, ?, 'F1', 1, ?, 1, ?)")
        .bind(sid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, ?, ?)")
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 初期設定保存（v1）
    let res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            pct: Some(50),
            target_layers: Some(2),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let j1 = body_2000_check(res).await;
    let v1 = j1["auto_paint_version"].as_u64().unwrap();
    assert_eq!(v1, 1);

    // 同じDBでプロセス内状態を作り直し、未来の版と旧タブを検証する。
    let state = Arc::new(AppState::new(test_config(), state.pool.clone(),
        Board::from_terrain(50, 50, &vec![1u8; 2500]), MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let future = update_auto_paint(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1), pct: Some(25), base_version: Some(v1 + 1),
            ..Default::default()
        })).await;
    assert_eq!(future.status(), StatusCode::CONFLICT);

    // 端末Bが target_layers だけ更新（v1 -> v2）
    let res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            target_layers: Some(5),
            base_version: Some(v1),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let j2 = body_2000_check(res).await;
    assert_eq!(j2["auto_paint_target_layers"], 5);
    assert_eq!(j2["auto_paint_pct"], 50);

    // 端末Aが古い base_version=v1 で別項目 pct だけ更新 -> 競合せず成功し、端末Bの target_layers=5 を維持する（v3）
    let res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            pct: Some(75),
            base_version: Some(v1),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let j3 = body_2000_check(res).await;
    assert_eq!(j3["auto_paint_pct"], 75);
    assert_eq!(j3["auto_paint_target_layers"], 5);

    // 端末Cが古い base_version=v1 で同じ項目 pct を更新 -> 409 Conflict で競合検出
    let res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            pct: Some(25),
            base_version: Some(v1),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let read = get_me(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ap_ver"));
    let save = update_auto_paint(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ap_ver"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1), pct: Some(100), base_version: Some(3),
            ..Default::default()
        }));
    let (profile, saved) = tokio::join!(read, save);
    assert_eq!(saved.status(), StatusCode::OK);
    let profile = body_2000_check(profile).await;
    let pair = (profile["auto_paint_version"].as_u64(), profile["auto_paint_pct"].as_u64());
    assert!(matches!(pair, (Some(3), Some(75)) | (Some(4), Some(100))), "{pair:?}");

    // 全域方針の編集中に別端末が範囲へ切り替え、WS がまだ届いていない。
    let save = |patch| update_auto_paint(ConnectInfo(addr), State(state.clone()),
        auth_headers("tok_ap_ver"), Json(patch));
    let old = || AutoPaintConfigPayload {
        expected_faction_id: Some(1), base_version: Some(4), ..Default::default()
    };
    assert_eq!(save(AutoPaintConfigPayload {
        mode: Some(crate::board::AutoPaintMode::Targeted), enabled: Some(false), ..old()
    }).await.status(), StatusCode::OK);
    assert_eq!(save(AutoPaintConfigPayload {
        strategy: Some(crate::board::AutoPaintStrategy::Defend), ..old()
    }).await.status(), StatusCode::CONFLICT);
    assert_eq!(save(AutoPaintConfigPayload {
        strategy_faction_id: Some(0), ..old()
    }).await.status(), StatusCode::CONFLICT);
    let latest = body_2000_check(save(AutoPaintConfigPayload {
        pct: Some(50), ..old()
    }).await).await;
    assert_eq!(latest["auto_paint_mode"], "targeted");
    assert_eq!(latest["auto_paint_pct"], 50);

    // 再起動後にも項目別の版が残ることを確認し、認証レート制限は前半から分離する。
    // 一連の確認・競合・再保存を時間経過による認証枠の回復に依存させない。
    let mut fixture = AppState::new(test_config(), state.pool.clone(),
        Board::from_terrain(50, 50, &vec![1u8; 2500]), MapGenParams::default_with_seed(1), 1);
    fixture.ip_limiter = crate::auth::RateLimiter::with_burst(32.0, 10.0);
    fixture.account_limiter = crate::auth::RateLimiter::with_burst(32.0, 10.0);
    let state = Arc::new(fixture);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let save = |patch| update_auto_paint(ConnectInfo(addr), State(state.clone()),
        auth_headers("tok_ap_ver"), Json(patch));
    let targets = |x| serde_json::from_value::<AutoPaintTargetsInput>(
        serde_json::json!({"rects": [], "cells": [[x, 1]]})).unwrap();
    let update = |version, x| AutoPaintConfigPayload {
        base_version: Some(version), targets: Some(targets(x)), ..old()
    };
    let v = latest["auto_paint_version"].as_u64().unwrap();
    assert_eq!(save(update(v, 1)).await.status(), StatusCode::OK);
    assert_eq!(save(update(v, 2)).await.status(), StatusCode::CONFLICT);
    let profile = body_2000_check(get_me(ConnectInfo(addr), State(state.clone()),
        auth_headers("tok_ap_ver")).await).await;
    assert_eq!(profile["auto_paint_version"], v + 1);
    // 範囲は最新だが割合は編集開始時のまま。割合の真の競合を隠さない。
    let mixed = |pct| AutoPaintConfigPayload {
        pct, field_versions: [("targets".into(), v + 1)].into(),
        ..update(v - 1, 2)
    };
    assert_eq!(save(mixed(Some(75))).await.status(), StatusCode::CONFLICT);
    assert_eq!(save(mixed(None)).await.status(), StatusCode::OK);
    assert_eq!(save(update(v + 1, 3)).await.status(), StatusCode::CONFLICT);
    assert_eq!(save(update(v + 2, 3)).await.status(), StatusCode::OK);

    // 編集開始後に切断し、Botが平時の方針に戻してから再接続する。
    let enabled = body_2000_check(save(AutoPaintConfigPayload {
        base_version: Some(v + 3), enabled: Some(true), reserve_ap: Some(1), ..old()
    }).await).await;
    let draft = enabled["auto_paint_version"].as_u64().unwrap();
    for (online, expected) in [(true, 0), (false, 1), (false, 0)] {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let mut connected = std::collections::HashSet::new();
        if online { connected.insert(uid); }
        let changed = crate::debug_bot::strategy::apply_auto_paint_strategy_updates(
            &mut tx, 1, &Default::default(), &Default::default(), &Default::default(),
            &Default::default(), &Default::default(), None, &Default::default(), &connected, 100,
        ).await.unwrap();
        assert_eq!(changed, expected);
        tx.commit().await.unwrap();
    }
    let reserve = |version| AutoPaintConfigPayload {
        base_version: Some(version), reserve_ap: Some(10), ..old()
    };
    assert_eq!(save(reserve(draft)).await.status(), StatusCode::CONFLICT);
    assert_eq!(save(update(draft, 4)).await.status(), StatusCode::CONFLICT);
    let unrelated = save(AutoPaintConfigPayload {
        base_version: Some(draft), target_layers: Some(3), ..old()
    }).await;
    assert_eq!(unrelated.status(), StatusCode::OK);
    let latest = body_2000_check(unrelated).await["auto_paint_version"].as_u64().unwrap();
    assert_eq!(latest, draft + 2);
    assert_eq!(save(reserve(latest)).await.status(), StatusCode::OK);

}

#[tokio::test]
async fn rejoin_same_faction_invalidates_pre_leave_auto_paint_save() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    for (x, y) in [(2usize, 2usize), (3usize, 2usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader_id = insert_test_user(&state.pool, "rejoin_leader", "tok_rejoin_leader").await;
    let member_id = insert_test_user(&state.pool, "rejoin_member", "tok_rejoin_member").await;
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, allow_auto_paint, join_policy) VALUES (1, 1, '再加入国', 1, 1, '2026-01-01T00:00:00Z', 1, 0)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, '2026-01-01T00:00:00Z'), (1, ?, 0, '2026-01-01T00:00:00Z')")
        .bind(member_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1, ap = 20 WHERE id IN (1, ?)")
        .bind(member_id)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr = SocketAddr::from(([127, 0, 0, 31], 10001));
    let old_targets = AutoPaintTargetsInput {
        alliance_support: None,
        rects: vec![crate::board::AutoPaintRect { x1: 3, y1: 2, x2: 4, y2: 2, color_id: None }],
        cells: vec![],
    };

    // 1. 脱退前に ON + 範囲を保存（v1）
    let res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            pct: Some(100),
            mode: Some(crate::board::AutoPaintMode::Targeted),
            targets: Some(AutoPaintTargetsInput {
                alliance_support: old_targets.alliance_support,
                rects: old_targets.rects.clone(),
                cells: vec![],
            }),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let saved = body_2000_check(res).await;
    let old_ver = saved["auto_paint_version"].as_u64().unwrap();
    assert_eq!(old_ver, 1);

    // 2. 脱退して同じ勢力に再加入（同じセッション・同じ勢力ID）
    let leave_res = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Path(1),
    )
    .await;
    assert_eq!(leave_res.status(), StatusCode::OK);

    let join_res = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Path(1),
    )
    .await;
    assert_eq!(join_res.status(), StatusCode::OK);

    // 3. 旧所属時の base_version 付き ON + 範囲保存は 409
    let stale_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            pct: Some(100),
            mode: Some(crate::board::AutoPaintMode::Targeted),
            targets: Some(AutoPaintTargetsInput {
                alliance_support: old_targets.alliance_support,
                rects: old_targets.rects.clone(),
                cells: vec![],
            }),
            base_version: Some(old_ver),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);

    // 4. 版未指定（旧クライアント想定）の ON + 範囲保存も 409
    let legacy_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            pct: Some(100),
            mode: Some(crate::board::AutoPaintMode::Targeted),
            targets: Some(AutoPaintTargetsInput {
                alliance_support: old_targets.alliance_support,
                rects: old_targets.rects.clone(),
                cells: vec![],
            }),
            base_version: None,
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(legacy_res.status(), StatusCode::CONFLICT);

    // 5. DB の OFF・空範囲と次 Tick の AP が維持されていること
    let (db_enabled, db_mode, db_targets, ap_before): (i64, String, String, i64) = sqlx::query_as(
        "SELECT auto_paint_enabled, auto_paint_mode, auto_paint_targets, ap FROM users WHERE id = ?",
    )
    .bind(member_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_enabled, 0);
    assert_eq!(db_mode, "all");
    assert_eq!(db_targets, "{}");

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(changed.is_empty());
    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(member_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, ap_before);

    // 6. 現行の所属で設定を読み直した後の保存は通る
    let me_res = get_me(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
    )
    .await;
    let me = body_2000_check(me_res).await;
    let current_ver = me["auto_paint_version"].as_u64().unwrap();
    assert!(current_ver > old_ver);

    let ok_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            pct: Some(50),
            mode: Some(crate::board::AutoPaintMode::All),
            base_version: Some(current_ver),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);
}

#[tokio::test]
async fn rejoin_then_faction_disables_allows_personal_off_with_version() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    for (x, y) in [(2usize, 2usize), (3usize, 2usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader_id = insert_test_user(&state.pool, "rejoin_off_leader", "tok_rejoin_off_leader").await;
    let member_id = insert_test_user(&state.pool, "rejoin_off_member", "tok_rejoin_off_member").await;
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, allow_auto_paint, join_policy) VALUES (1, 1, '禁止切替国', 1, 1, '2026-01-01T00:00:00Z', 1, 0)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, '2026-01-01T00:00:00Z'), (1, ?, 0, '2026-01-01T00:00:00Z')")
        .bind(member_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1, ap = 20 WHERE id IN (1, ?)")
        .bind(member_id)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr = SocketAddr::from(([127, 0, 0, 31], 10002));

    // 1. 脱退 → 再加入
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rejoin_off_member"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rejoin_off_member"),
            Path(1),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2. 現行版で個人設定を ON にする
    let me_res = get_me(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_off_member"),
    )
    .await;
    let joined_ver = body_2000_check(me_res).await["auto_paint_version"].as_u64().unwrap();

    let on_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_off_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(true),
            reserve_ap: Some(0),
            target_layers: Some(1),
            mode: Some(crate::board::AutoPaintMode::All),
            base_version: Some(joined_ver),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(on_res.status(), StatusCode::OK);
    let enabled_ver = body_2000_check(on_res).await["auto_paint_version"].as_u64().unwrap();
    assert!(enabled_ver > joined_ver);

    // 3. 勢力方針で自動塗りを禁止
    let disable_policy_res = update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_off_leader"),
        Path(1),
        Json(FactionSettingsPayload {
            expected_join_policy: None,
            allow_auto_paint: Some(false),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(disable_policy_res.status(), StatusCode::OK);

    // 4. 古い版・版未指定での OFF 上書きは引き続き 409 で拒否される
    assert_eq!(
        update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rejoin_off_member"),
            Json(AutoPaintConfigPayload {
                expected_faction_id: Some(1),
                enabled: Some(false),
                base_version: Some(joined_ver),
                ..Default::default()
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rejoin_off_member"),
            Json(AutoPaintConfigPayload {
                expected_faction_id: Some(1),
                enabled: Some(false),
                base_version: None,
                ..Default::default()
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 5. 現在確認済みの版を付けた OFF 専用 PATCH は成功する
    let off_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rejoin_off_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            enabled: Some(false),
            base_version: Some(enabled_ver),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(off_res.status(), StatusCode::OK);
    let off_body = body_2000_check(off_res).await;
    assert_eq!(off_body["auto_paint_enabled"], false);
    assert!(off_body["auto_paint_version"].as_u64().unwrap() > enabled_ver);

    // 6. 勢力方針で再許可しても個人設定は OFF のままで、次 Tick で AP を消費しない
    state.faction_settings_cooldown.clear();
    let enable_policy_res = update_faction_settings(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 31], 10003))),
        State(state.clone()),
        auth_headers("tok_rejoin_off_leader"),
        Path(1),
        Json(FactionSettingsPayload {
            expected_join_policy: None,
            allow_auto_paint: Some(true),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(enable_policy_res.status(), StatusCode::OK);

    let (db_enabled, ap_before): (i64, i64) =
        sqlx::query_as("SELECT auto_paint_enabled, ap FROM users WHERE id = ?")
            .bind(member_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(db_enabled, 0);
    assert_eq!(ap_before, 20);
    let before = state.board.read().cells.clone();

    let changed = state.run_auto_paint_tick(1).await.unwrap();
    assert!(changed.is_empty());
    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(member_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, ap_before);
    assert_eq!(state.board.read().cells, before);

    // 同一盤面・APで個人設定だけをONに戻すと隣接する空き地を塗れる。
    let on = update_auto_paint(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_rejoin_off_member"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1), enabled: Some(true),
            base_version: off_body["auto_paint_version"].as_u64(),
            ..Default::default()
        }),
    ).await;
    assert_eq!(on.status(), StatusCode::OK);
    assert!(!state.run_auto_paint_tick(1).await.unwrap().is_empty());
    assert!(state.board.read().cells.iter().zip(&before)
        .any(|(new, old)| old.faction_id == 0 && new.faction_id == 1));
    let ap_on: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(member_id).fetch_one(&state.pool).await.unwrap();
    assert!(ap_on < ap_before);
}

#[tokio::test]
async fn war_end_reconcile_bumps_only_changed_auto_paint_version_fields() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = chrono::Utc::now().to_rfc3339();
    let uid_target = insert_test_user(&state.pool, "rec_target", "tok_rec_target").await;
    let uid_unchanged = insert_test_user(&state.pool, "rec_unchanged", "tok_rec_unchanged").await;
    let uid_defend = insert_test_user(&state.pool, "rec_defend", "tok_rec_defend").await;

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, allow_auto_paint) VALUES
         (1, 1, 'F1', 1, ?, ?, 1),
         (2, 1, 'F2', 2, ?, ?, 1),
         (3, 1, 'F3', 3, ?, ?, 1)",
    )
    .bind(uid_target)
    .bind(&now)
    .bind(uid_unchanged)
    .bind(&now)
    .bind(uid_defend)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?), (1, 1, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let base_versions = serde_json::json!({
        "version": 5,
        "enabled": 1,
        "pct": 2,
        "ap_mode": 0,
        "reserve_ap": 0,
        "mode": 1,
        "target_layers": 1,
        "targets": 1,
        "strategy": 4,
        "strategy_faction_id": 5,
        "membership_reset": false
    })
    .to_string();

    sqlx::query("UPDATE users SET faction_id = 1, auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 2, auto_paint_pct = 50, auto_paint_versions = ? WHERE id = ?")
        .bind(&base_versions)
        .bind(uid_target)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1, auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 0, auto_paint_pct = 50, auto_paint_versions = ? WHERE id = ?")
        .bind(&base_versions)
        .bind(uid_unchanged)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET faction_id = 1, auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = 2, auto_paint_pct = 50, auto_paint_versions = ? WHERE id = ?")
        .bind(&base_versions)
        .bind(uid_defend)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 勢力(1, 2)の戦争終了（まだ勢力(1, 3)の戦争が残る）
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2")
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::db::reconcile_auto_paint_after_war_end_in_tx(&mut tx, 1, 1, 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // target 指定ユーザー: target のみ 2 -> 0 に変わり、version と strategy_faction_id だけ +1
    let (s_a, tf_a, v_a): (String, i64, String) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id, auto_paint_versions FROM users WHERE id = ?",
    )
    .bind(uid_target)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let v_a: serde_json::Value = serde_json::from_str(&v_a).unwrap();
    assert_eq!(s_a, "invade");
    assert_eq!(tf_a, 0);
    assert_eq!(v_a["version"], 6);
    assert_eq!(v_a["strategy_faction_id"], 6);
    assert_eq!(v_a["strategy"], 4, "方針自体は変わっていないため版を進めない");
    assert_eq!(v_a["pct"], 2, "無関係な項目の版を進めない");

    // target=0 だったユーザー: 値が変わらないため版を進めない
    let (s_b, tf_b, v_b): (String, i64, String) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id, auto_paint_versions FROM users WHERE id = ?",
    )
    .bind(uid_unchanged)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let v_b: serde_json::Value = serde_json::from_str(&v_b).unwrap();
    assert_eq!(s_b, "invade");
    assert_eq!(tf_b, 0);
    assert_eq!(v_b["version"], 5, "値が変わらない行は版を進めない");

    // 古い base_version=5 での別項目（pct）の独立した保存は成功する
    let addr = SocketAddr::from(([127, 0, 0, 32], 10001));
    let pct_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rec_target"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            pct: Some(75),
            base_version: Some(5),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(pct_res.status(), StatusCode::OK);

    // 古い base_version=5 での strategy_faction_id 保存は 409 で拒否される
    let stale_res = update_auto_paint(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rec_target"),
        Json(AutoPaintConfigPayload {
            expected_faction_id: Some(1),
            strategy: Some(crate::board::AutoPaintStrategy::Invade),
            strategy_faction_id: Some(2),
            base_version: Some(5),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);

    // 2. 最後の戦争 (1, 3) 終了
    let mut tx2 = state.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 3")
        .execute(&mut *tx2)
        .await
        .unwrap();
    crate::db::reconcile_auto_paint_after_war_end_in_tx(&mut tx2, 1, 1, 3)
        .await
        .unwrap();
    tx2.commit().await.unwrap();

    // unchanged ユーザー: invade -> default に変わり、version と strategy だけ +1（strategy_faction_id は 0 のままなので据え置き）
    let (s_b2, tf_b2, v_b2): (String, i64, String) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id, auto_paint_versions FROM users WHERE id = ?",
    )
    .bind(uid_unchanged)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let v_b2: serde_json::Value = serde_json::from_str(&v_b2).unwrap();
    assert_eq!(s_b2, "default");
    assert_eq!(tf_b2, 0);
    assert_eq!(v_b2["version"], 6);
    assert_eq!(v_b2["strategy"], 6);
    assert_eq!(v_b2["strategy_faction_id"], 5);

    // defend ユーザーは最後の戦争終了の影響を受けず版は 5 のまま
    let v_c: String = sqlx::query_scalar("SELECT auto_paint_versions FROM users WHERE id = ?")
        .bind(uid_defend)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let v_c: serde_json::Value = serde_json::from_str(&v_c).unwrap();
    assert_eq!(v_c["version"], 5);
}

#[tokio::test]
async fn reconcile_startup_step_3e_rejects_stale_strategy_but_allows_pct() {
    let pool = init_memory_db().await.unwrap();
    let uid = insert_test_user(&pool, "startup_strategy", "tok_startup_strategy").await;
    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, ?, ?)")
        .bind(uid).bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, ?, 0, ?)")
        .bind(uid).bind(&now).execute(&pool).await.unwrap();
    sqlx::query("UPDATE users SET faction_id = 1, auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 0, auto_paint_versions = ? WHERE id = ?")
        .bind(r#"{"version":5,"strategy":5,"strategy_faction_id":3,"pct":2}"#)
        .bind(uid).execute(&pool).await.unwrap();

    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    board.cells[0].faction_id = 1;
    board.cells[0].color_id = 1;
    board.cells[0].layers = 1;
    board.cells[0].set_core(true);
    crate::db::reconcile_board_and_db_on_startup(&pool, 1, &mut board, &crate::state::ApConfig::default())
        .await.unwrap();
    let tracker: sqlx::types::Json<crate::state::AutoPaintVersionTracker> =
        sqlx::query_scalar("SELECT auto_paint_versions FROM users WHERE id = ?")
            .bind(uid).fetch_one(&pool).await.unwrap();
    assert_eq!((tracker.version, tracker.strategy, tracker.strategy_faction_id), (6, 6, 3));

    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr = SocketAddr::from(([127, 0, 0, 33], 10001));
    for (strategy, pct, expected) in [
        (Some(crate::board::AutoPaintStrategy::Defend), None, StatusCode::CONFLICT),
        (None, Some(75), StatusCode::OK),
    ] {
        let response = update_auto_paint(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_startup_strategy"),
            Json(AutoPaintConfigPayload {
                expected_faction_id: Some(1),
                base_version: Some(5),
                strategy,
                pct,
                ..Default::default()
            }),
        ).await;
        assert_eq!(response.status(), expected);
    }
}

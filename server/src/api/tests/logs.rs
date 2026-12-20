use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

#[tokio::test]
async fn join_leave_and_kick_record_faction_player_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'leader1', 'h', 30, 0, ?), (2, 'member2', 'h', 30, 0, ?), (3, 'member3', 'h', 30, 0, ?)")
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    for (uid, tok) in [(1, "tok_l1"), (2, "tok_m2"), (3, "tok_m3")] {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch() + 3600)")
            .bind(hash_session_token(tok))
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_user_session(tok.to_string(), uid, Utc::now().timestamp() + 3600);
    }

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let c_resp = create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(CreateFactionPayload { name: "木漏れ日藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    assert_eq!(c_resp.status(), StatusCode::CREATED);

    let detail = |token: &str| {
        get_faction_detail(ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(1))
    };

    // member2 が参加して脱退
    assert_eq!(detail("tok_m2").await.status(), StatusCode::FORBIDDEN);
    let j2 = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m2"),
        Path(1),
    )
    .await;
    assert_eq!(j2.status(), StatusCode::OK);
    assert_eq!(detail("tok_m2").await.status(), StatusCode::OK);
    let l2 = leave_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m2"),
        Path(1),
    )
    .await;
    assert_eq!(l2.status(), StatusCode::OK);
    assert_eq!(detail("tok_m2").await.status(), StatusCode::FORBIDDEN);

    // member3 が参加して追放
    let j3 = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m3"),
        Path(1),
    )
    .await;
    assert_eq!(j3.status(), StatusCode::OK);
    assert_eq!(detail("tok_m3").await.status(), StatusCode::OK);
    let k3 = kick_member(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Path(1),
        kick_payload(&state.pool, 1, 3).await,
    )
    .await;
    assert_eq!(k3.status(), StatusCode::OK);
    assert_eq!(detail("tok_m3").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(detail("tok_l1").await.status(), StatusCode::OK);

    let rows = sqlx::query(
        "SELECT user_id, username, faction_id, category, summary FROM player_logs ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    let summaries: Vec<(i64, String, String, String)> = rows
        .into_iter()
        .map(|r| {
            (
                r.get("user_id"),
                r.get("username"),
                r.get("category"),
                r.get("summary"),
            )
        })
        .collect();
    assert_eq!(
        summaries,
        vec![
            (1, "leader1".into(), "faction".into(), "(99, 1) に勢力「木漏れ日藩」を設立した（-1 AP / 保護期間 20 Tick）".into()),
            (2, "member2".into(), "faction".into(), "勢力「木漏れ日藩」に参加した".into()),
            (2, "member2".into(), "faction".into(), "勢力「木漏れ日藩」から脱退した".into()),
            (3, "member3".into(), "faction".into(), "勢力「木漏れ日藩」に参加した".into()),
            (3, "member3".into(), "faction".into(), "勢力「木漏れ日藩」から追放された（実行: leader1）".into()),
        ]
    );
}

#[tokio::test]
async fn get_player_logs_filters_visibility_scope_faction_search_and_pagination() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "alpha_u1", "tok_alpha_u1").await;
    let u2 = insert_test_user(&state.pool, "alpha_u2", "tok_alpha_u2").await;
    let u3 = insert_test_user(&state.pool, "beta_u3", "tok_beta_u3").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_alpha_u1"),
        Json(CreateFactionPayload { name: "蒼空藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '蒼空藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_alpha_u2"),
        Path(f1),
    )
    .await;

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_beta_u3"),
        Json(CreateFactionPayload { name: "紅蓮藩".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '紅蓮藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 勢力1の内部限定ログを追加
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "alpha_u1", f1, "faction", "alpha_u2 の権限を変更した（開戦）").with_visibility(LOG_VISIBILITY_FACTION),
    )
    .await;
    // 検索・ページネーション用の公開ログを追加
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "alpha_u2", f1, "territory", "(10, 20) の空き地を塗った (-1 AP)"),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u3, "beta_u3", f2, "territory", "(30, 40) の空き地を塗った (-1 AP)"),
    ).await;

    let parse_logs = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 1) 未ログインは公開ログのみ（勢力限定ログは含まれない）
    let anon_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None,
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
    let anon_summaries: Vec<String> = anon_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(!anon_summaries.iter().any(|s| s.contains("権限を変更した")));

    // 2) 他勢力メンバーにも勢力1の限定ログは見えない
    let beta_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_beta_u3"),
            axum::extract::Query(LogsQuery {
                category: None,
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
    let beta_summaries: Vec<String> = beta_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert!(!beta_summaries.iter().any(|s| s.contains("権限を変更した")));

    // 3) 自勢力メンバーには勢力限定ログが見える
    let alpha_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let alpha_logs = alpha_json["logs"].as_array().unwrap();
    assert!(alpha_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("権限を変更した") && v["visibility"] == LOG_VISIBILITY_FACTION));
    assert!(alpha_logs.iter().all(|v| v["faction_id"] == f1));

    // 4) scope=mine とキーワード検索・ページネーション
    let mine_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(1),
                before_id: None,
                after_id: None,
                scope: Some("mine".into()),
                faction_id: None,
                q: Some("空き地".into()),
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(mine_json["logs"].as_array().unwrap().len(), 1);
    assert_eq!(mine_json["logs"][0]["username"], "alpha_u2");
    assert_eq!(mine_json["has_more"], false);

    // 5) 2件以上ある条件で limit=2 ページネーション確認
    let p1 = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u1"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(2),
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
    assert_eq!(p1["logs"].as_array().unwrap().len(), 2);
    assert_eq!(p1["has_more"], true);
    let cursor = p1["next_before_id"].as_i64().unwrap();
    let p2 = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_alpha_u1"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(2),
                before_id: Some(cursor),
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
    assert!(!p2["logs"].as_array().unwrap().is_empty());
    assert!(p2["logs"]
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["id"].as_i64().unwrap() < cursor));
}

#[tokio::test]
async fn leader_transfer_records_named_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "tr_l1", "tok_tr_l1").await;
    let m1 = insert_test_user(&state.pool, "tr_m1", "tok_tr_m1").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_l1"),
        Json(CreateFactionPayload { name: "東雲藩".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '東雲藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_m1"),
        Path(f1),
    )
    .await;
    let transfer_resp = transfer_faction_leader(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tr_l1"),
        Path(f1),
        Json(TransferLeaderPayload { target_user_id: m1 }),
    )
    .await;
    assert_eq!(transfer_resp.status(), StatusCode::OK);

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "勢力「東雲藩」の新リーダーに就任した"));
}

#[tokio::test]
async fn join_empty_faction_promotes_leader_with_notification_and_log() {
    check_leader_promotion(false).await;
    check_leader_promotion(true).await;
}

async fn check_leader_promotion(keep_member: bool) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let old_leader = insert_test_user(&state.pool, "old_l", "tok_old_l").await;
    let newcomer = insert_test_user(&state.pool, "new_l", "tok_new_l").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_old_l"),
        Json(CreateFactionPayload { name: "無人予定国".into(), color_id: 9, x: Some(99), y: Some(9), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '無人予定国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    // 領土を持つ無人勢力に参加したプレイヤーのリーダー就任を検証
    sqlx::query("UPDATE factions SET leader_user_id = 0, join_policy = 0 WHERE id = ?")
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let (other_tx, mut other_rx) = tokio::sync::mpsc::channel(8);
    if keep_member {
        state.register_ws_user_sender(old_leader, "tok_old_l".to_string(), other_tx);
    } else {
        sqlx::query("DELETE FROM faction_members WHERE faction_id = ?")
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE users SET faction_id = 0 WHERE faction_id = ?")
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();

    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    state.register_ws_user_sender(newcomer, "tok_new_l".to_string(), tx);

    let join_resp = join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_new_l"),
        Path(fid),
    )
    .await;
    assert_eq!(join_resp.status(), StatusCode::OK);

    let frame = rx.try_recv().expect("無人勢力参加時にリーダー就任通知が届くべきです");
    assert_eq!(frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "faction_leader_transferred");
    assert_eq!(ev["faction_id"], fid);
    assert_eq!(ev["new_leader_user_id"], newcomer);
    assert_eq!(ev["new_leader_username"], "new_l");

    let summaries: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert!(summaries.iter().any(|s| s == "勢力「無人予定国」の新リーダーに就任した"));
    if keep_member {
        assert!(std::iter::from_fn(|| other_rx.try_recv().ok()).any(|frame| {
            serde_json::from_slice::<serde_json::Value>(&frame[1..]).unwrap() == ev
        }));
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE user_id=? AND title='勢力主交代'")
            .bind(old_leader).fetch_one(&state.pool).await.unwrap();
        assert_eq!(count, 1);
    }
}

#[tokio::test]
async fn get_player_logs_matches_target_faction_id_and_after_id_and_admin_config_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u1 = insert_test_user(&state.pool, "tf_u1", "tok_tf_u1").await;
    let u2 = insert_test_user(&state.pool, "tf_u2", "tok_tf_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tf_u1"),
        Json(CreateFactionPayload { name: "北星国".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '北星国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_tf_u2"),
        Json(CreateFactionPayload { name: "南十字国".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '南十字国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 勢力1の内部限定ログ（勢力2には見えてはいけない）
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "tf_u1", f1, "faction", "内部権限を更新した").with_visibility(LOG_VISIBILITY_FACTION),
    )
    .await;

    // 勢力1が勢力2の領土を奪取した公開ログ（target_faction_id = f2）
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "tf_u1", f1, "territory", "(10, 10) の「南十字国」領土を奪った (-1 AP)").with_target(f2),
    )
    .await;

    let parse_logs = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 勢力2が scope=faction で取得すると、相手（勢力1）による奪取ログが含まれ、勢力1の限定ログは含まれない
    let f2_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_tf_u2"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let f2_logs = f2_json["logs"].as_array().unwrap();
    assert!(f2_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("南十字国」領土を奪った") && v["target_faction_id"] == f2));
    assert!(!f2_logs
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("内部権限を更新した")));

    let latest_id = f2_logs[0]["id"].as_i64().unwrap();

    // 管理者設定変更（AP・コスト・ルール）を実行して system ログが増えること、after_id で差分取得できることを検証
    let adm_tok = "adm_cfg_tok".to_string();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(&adm_tok)
        .bind(Utc::now().to_rfc3339())
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_admin_session(adm_tok.clone(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert(header::COOKIE, HeaderValue::from_str(&format!("seiryokuzu_admin_session={}", adm_tok)).unwrap());

    let modified_ap = crate::state::ApConfig {
        max_ap: 120,
        ..Default::default()
    };
    let modified_cost = crate::board::CostConfig {
        claim_cost: 2,
        ..Default::default()
    };
    let modified_rules = crate::board::GameRulesConfig {
        max_layers: 6,
        ..Default::default()
    };

    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 同一値の再送信 (No-op) では重複ログを記録しない
    assert_eq!(
        admin_update_ap_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_ap, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin_update_cost_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminConfigUpdate { config: modified_cost, patch: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(modified_rules),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let diff_json = parse_logs(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: Some("system".into()),
                limit: Some(50),
                before_id: None,
                after_id: Some(latest_id),
                scope: None,
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    let diff_summaries: Vec<String> = diff_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["summary"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(diff_summaries.len(), 3);
    let ap_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("AP 設定を変更した"))
        .expect("AP設定変更ログが存在すること");
    assert_eq!(
        ap_log,
        &format!(
            "AP 設定を変更した（上限 {} AP → 120 AP）",
            crate::state::ApConfig::default().max_ap
        )
    );
    let cost_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("コスト設定を変更した"))
        .expect("コスト設定変更ログが存在すること");
    assert_eq!(
        cost_log,
        &format!(
            "コスト設定を変更した（空き地 {} AP → 2 AP）",
            crate::board::CostConfig::default().claim_cost
        )
    );
    let rules_log = diff_summaries
        .iter()
        .find(|s| s.starts_with("ゲームルールを変更した"))
        .expect("ゲームルール変更ログが存在すること");
    assert_eq!(
        rules_log,
        &format!(
            "ゲームルールを変更した（最大層数 {} 層 → 6 層）",
            crate::board::GameRulesConfig::default().max_layers
        )
    );

    // 全登録プレイヤーへ「システム」カテゴリ (kind = "info") でログと同一のメッセージが通知永続化されていること
    // （同一値再送信の No-op では重複通知されない）
    let season_id = state.current_season_id();
    for uid in [u1, u2] {
        let (notifs, _) = crate::db::list_user_notifications(&state.pool, season_id, uid, 60)
            .await
            .unwrap();
        let config_notifs: Vec<(&str, &str, &str)> = notifs
            .iter()
            .filter(|n| n.kind == "info")
            .map(|n| (n.kind.as_str(), n.title.as_str(), n.message.as_str()))
            .collect();
        assert_eq!(config_notifs.len(), 3);
        assert!(config_notifs.contains(&("info", "AP設定変更", ap_log.as_str())));
        assert!(config_notifs.contains(&("info", "コスト設定変更", cost_log.as_str())));
        assert!(config_notifs.contains(&("info", "ゲームルール変更", rules_log.as_str())));
    }
}

#[tokio::test]
async fn reject_log_hidden_after_manager_demotion_and_leave() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _leader = insert_test_user(&state.pool, "rj_leader", "tok_rj_leader").await;
    let vice = insert_test_user(&state.pool, "rj_vice", "tok_rj_vice").await;
    let applicant = insert_test_user(&state.pool, "rj_app", "tok_rj_app").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_leader"),
        Json(CreateFactionPayload { name: "拒否検証国".into(), color_id: 5, x: Some(99), y: Some(5), expected_ap_cost: None }),
    )
    .await;
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '拒否検証国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_vice"),
        Path(fid),
    )
    .await;
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    update_faction_settings(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rj_leader"),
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

    assert_eq!(
        request_join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_app"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid)
    .bind(applicant)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        reject_join_request(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            Path((fid, req_id)),
        )
        .await
        .status(),
        StatusCode::OK
    );

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    let has_reject_log = |json: &serde_json::Value| -> bool {
        json["logs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["summary"].as_str().unwrap().contains("参加申請を拒否した"))
    };

    // 権限保持中は操作者本人（副主）にも拒否ログが見える
    let before_demote = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(has_reject_log(&before_demote));

    // 権限を剥奪すると、実行者本人であっても scope=faction / scope=mine の両方で拒否ログが非公開になる
    // テスト内で連続権限変更を行うため、権限変更クールダウンをリセットする
    state.faction_perm_cooldown.clear();
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            Path((fid, vice)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: false,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for sc in ["faction", "mine"] {
        let after_demote = parse(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_rj_vice"),
                axum::extract::Query(LogsQuery {
                    category: None,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope: Some(sc.into()),
                    faction_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        assert!(!has_reject_log(&after_demote), "権限剥奪後は {} でも非公開になるべき", sc);
    }

    // 脱退後も scope=mine / scope=all で拒否ログは見えない
    assert_eq!(
        leave_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_vice"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    for sc in ["mine", "all"] {
        let after_leave = parse(
            get_player_logs(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_rj_vice"),
                axum::extract::Query(LogsQuery {
                    category: None,
                    limit: Some(50),
                    before_id: None,
                    after_id: None,
                    scope: Some(sc.into()),
                    faction_id: None,
                    q: None,
                    order: None,
                }),
            )
            .await,
        )
        .await;
        assert!(!has_reject_log(&after_leave), "脱退後は {} でも非公開になるべき", sc);
    }

    // 現リーダーは引き続き拒否ログ・申請送信ログの両方を閲覧でき、申請者本人は申請送信ログのみ閲覧できる
    let leader_json = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_leader"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("faction".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(has_reject_log(&leader_json));

    let app_json = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rj_app"),
            axum::extract::Query(LogsQuery {
                category: None,
                limit: Some(50),
                before_id: None,
                after_id: None,
                scope: Some("mine".into()),
                faction_id: None,
                q: None,
                order: None,
            }),
        )
        .await,
    )
    .await;
    assert!(app_json["logs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["summary"].as_str().unwrap().contains("参加申請を送信した")));
    assert!(!has_reject_log(&app_json));
}

async fn log_search_burst_test_state() -> Arc<AppState> {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.dev_mode = true;
    let mut state = AppState::new(cfg, pool, board, params, 1);
    // DB 照会にかかる時間に左右されず、初期の検索枠を使い切った時の応答を検証する。
    state.log_search_limiter.disable_refill_for_test();
    *state.phase_override.write() = Some(SeasonPhase::Active);
    Arc::new(state)
}

#[tokio::test]
async fn player_and_admin_logs_support_visibility_order_asc_union_validation_and_search_limit() {
    let state = log_search_burst_test_state().await;

    let u1 = insert_test_user(&state.pool, "ord_u1", "tok_ord_u1").await;
    let u2 = insert_test_user(&state.pool, "ord_u2", "tok_ord_u2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ord_u1"),
        Json(CreateFactionPayload { name: "順風国".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '順風国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ord_u2"),
        Json(CreateFactionPayload { name: "逆風国".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '逆風国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    state.cache_admin_session("adm_ord_tok".into(), "admin".into(), Utc::now().timestamp() + 3600).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_ord_tok"));

    // デバッグ勢力一括生成が player_logs に記録されること
    let seed_resp = admin_debug_seed_factions(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(AdminSeedFactionsPayload {
            entity_generation: None,
            expected_max_ap: None,
            faction_count: Some(1),
            members_per_faction: Some(1),
            initial_ap: Some(30),
            place_initial_core: Some(false),
            operation_id: None,
            lookup_only: None,
        }),
    )
    .await;
    assert_eq!(seed_resp.status(), StatusCode::OK);
    let seed_logs: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'system' AND summary LIKE '%デバッグ勢力を%'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(seed_logs.len(), 1);

    // 各公開範囲および UNION 経路検証用ログを挿入
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "ord_u1", f1, "faction", "勢力限定ログA").with_visibility(LOG_VISIBILITY_FACTION),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "ord_u2", f1, "faction", "申請送信ログB").with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u1, "ord_u1", f1, "faction", "拒否操作ログC").with_visibility(LOG_VISIBILITY_FACTION_MANAGER_ONLY),
    ).await;
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(1, u2, "ord_u2", f2, "territory", "(5, 5) の「順風国」領土を奪った").with_target(f1),
    ).await;

    let parse = |resp: Response| async move {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };

    // 不正クエリパラメータは 400 Bad Request
    assert_eq!(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                scope: Some("invalid".into()), faction_id: None, q: None, order: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                scope: None, faction_id: None, q: None, order: Some("sideways".into()),
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                faction_id: None, visibility: Some("bad_vis".into()), season_id: None, q: None, order: None,
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: None, before_id: None, after_id: None,
                faction_id: None, visibility: None, season_id: None, q: None, order: Some("bad_ord".into()),
            }),
        ).await.status(),
        StatusCode::BAD_REQUEST
    );

    // admin_get_logs: visibility=manager で visibility 2, 3 のみ返り、visibility フィールドが付与されること
    let mgr_json = parse(
        admin_get_logs(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            axum::extract::Query(AdminLogsQuery {
                category: None, limit: Some(50), before_id: None, after_id: None,
                faction_id: Some(f1), visibility: Some("manager".into()), season_id: Some(1), q: None, order: None,
            }),
        ).await,
    ).await;
    let mgr_logs = mgr_json["logs"].as_array().unwrap();
    assert_eq!(mgr_logs.len(), 2);
    assert!(mgr_logs.iter().all(|v| matches!(v["visibility"].as_i64(), Some(2) | Some(3))));

    // scope=faction (UNION経路) + order=asc + next_after_id によるページングと重複なし確認
    let asc_p1 = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ord_u1"),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(3), before_id: None, after_id: None,
                scope: Some("faction".into()), faction_id: None, q: None, order: Some("asc".into()),
            }),
        ).await,
    ).await;
    assert_eq!(asc_p1["has_more"], true);
    let next_after = asc_p1["next_after_id"].as_i64().unwrap();
    let asc_p2 = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ord_u1"),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(10), before_id: None, after_id: Some(next_after),
                scope: Some("faction".into()), faction_id: None, q: None, order: Some("asc".into()),
            }),
        ).await,
    ).await;
    let mut all_ids: Vec<i64> = asc_p1["logs"].as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect();
    let p2_ids: Vec<i64> = asc_p2["logs"].as_array().unwrap().iter().map(|v| v["id"].as_i64().unwrap()).collect();
    all_ids.extend(p2_ids);
    // 設立(0), 限定A(1), 申請B(2), 拒否C(3), target奪取(0) の5件が厳密昇順かつ重複なし
    assert_eq!(all_ids.len(), 5);
    assert!(all_ids.windows(2).all(|w| w[0] < w[1]));
    assert!(asc_p2["logs"].as_array().unwrap().iter().any(|v| v["target_faction_id"] == f1));

    // 矛盾範囲 (before_id <= after_id + 1) は早期空返却
    let empty_range = parse(
        get_player_logs(
            ConnectInfo(addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(50), before_id: Some(6), after_id: Some(5),
                scope: None, faction_id: None, q: None, order: None,
            }),
        ).await,
    ).await;
    assert!(empty_range["logs"].as_array().unwrap().is_empty());
    assert_eq!(empty_range["has_more"], false);

    // q 検索専用レートリミット（別IPで検証：バースト8超過の9回目で 429、qなしは 200）
    let search_addr: SocketAddr = "10.0.0.99:12345".parse().unwrap();
    for i in 0..8 {
        let r = get_player_logs(
            ConnectInfo(search_addr),
            State(state.clone()),
            HeaderMap::new(),
            axum::extract::Query(LogsQuery {
                category: None, limit: Some(10), before_id: None, after_id: None,
                scope: None, faction_id: None, q: Some("順風".into()), order: None,
            }),
        ).await;
        assert_eq!(r.status(), StatusCode::OK, "検索 {} 回目は成功すべき", i + 1);
    }
    let limited = get_player_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: None, limit: Some(10), before_id: None, after_id: None,
            scope: None, faction_id: None, q: Some("順風".into()), order: None,
        }),
    ).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let normal_read = get_player_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: None, limit: Some(10), before_id: None, after_id: None,
            scope: None, faction_id: None, q: None, order: None,
        }),
    ).await;
    assert_eq!(normal_read.status(), StatusCode::OK);
}

#[tokio::test]
async fn logs_endpoints_validate_category_and_admin_search_rate_limit_and_public_log_broadcast() {
    let state = log_search_burst_test_state().await;

    let u_solo = insert_test_user(&state.pool, "solo_log_u", "tok_solo_log").await;
    state.cache_admin_session(
        "adm_log_chk_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_log_chk_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1) 無効な category 指定は player / admin ともに 400 Bad Request
    let bad_player_cat = get_player_logs(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
        axum::extract::Query(LogsQuery {
            category: Some("unknown".into()),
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
    assert_eq!(bad_player_cat.status(), StatusCode::BAD_REQUEST);

    let bad_admin_cat = admin_get_logs(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: Some("invalid_cat".into()),
            limit: Some(10),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(bad_admin_cat.status(), StatusCode::BAD_REQUEST);

    // 2) admin_get_logs の q 検索専用レートリミット（9回目で 429、qなしは 200）
    let search_addr: SocketAddr = "10.0.0.123:12345".parse().unwrap();
    for i in 0..8 {
        let r = admin_get_logs(
            ConnectInfo(search_addr),
            State(state.clone()),
            adm_headers.clone(),
            axum::extract::Query(AdminLogsQuery {
                category: None,
                limit: Some(10),
                before_id: None,
                after_id: None,
                faction_id: None,
                visibility: None,
                season_id: None,
                q: Some("検索語".into()),
                order: None,
            }),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK, "管理者検索 {} 回目は成功すべき", i + 1);
    }
    let adm_limited = admin_get_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(10),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: None,
            q: Some("検索語".into()),
            order: None,
        }),
    )
    .await;
    assert_eq!(adm_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let adm_plain = admin_get_logs(
        ConnectInfo(search_addr),
        State(state.clone()),
        adm_headers.clone(),
        axum::extract::Query(AdminLogsQuery {
            category: None,
            limit: Some(10),
            before_id: None,
            after_id: None,
            faction_id: None,
            visibility: None,
            season_id: None,
            q: None,
            order: None,
        }),
    )
    .await;
    assert_eq!(adm_plain.status(), StatusCode::OK);

    // 3) 個別AP付与（監査ログ専用）は public_log_updated を配信せず、無所属ユーザー削除では配信される
    let mut bcast_rx = state.broadcast_tx.subscribe();
    assert_eq!(
        admin_debug_grant_ap(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers.clone(),
            Json(AdminGrantApPayload {
                entity_generation: None,
                expected_max_ap: None,
                expected_user_count: None,
                user_id: Some(u_solo),
                amount: 5,
                mode: Some("add".into()),
                operation_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "個別AP付与（apカテゴリ・監査ログ専用）では public_log_updated をブロードキャストしないべきです"
    );

    let del_payload = delete_user_payload(&state, u_solo).await;
    assert_eq!(
        admin_delete_user(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Path(u_solo),
            del_payload,
        )
        .await
        .status(),
        StatusCode::OK
    );
    let ev3: serde_json::Value =
        serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev3["type"], "public_log_updated");
}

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

#[tokio::test]
async fn log_search_semaphore_returns_429_when_saturated() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // セマフォを全枠占有した状態でキーワード付きログ検索を実行
    let _permits = state.log_search_sem.acquire_many(6).await.unwrap();
    let resp = get_player_logs(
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
            q: Some("test".to_string()),
            order: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn get_player_logs_returns_viewer_identity_for_guest_authenticated_and_early_empty_responses() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'leader', 'h', 30, 1, ?), (2, 'member', 'h', 30, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 0, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    for (uid, tok) in [(1, "tok_viewer_leader"), (2, "tok_viewer_member")] {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, unixepoch() + 3600)")
            .bind(hash_session_token(tok))
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_user_session(tok.to_string(), uid, Utc::now().timestamp() + 3600);
    }

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let fetch = |headers: HeaderMap, query: LogsQuery| {
        let state = state.clone();
        async move {
            let resp = get_player_logs(
                ConnectInfo(addr),
                State(state),
                headers,
                axum::extract::Query(query),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        }
    };

    // ゲスト
    let guest_json = fetch(
        HeaderMap::new(),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(guest_json["viewer_user_id"], serde_json::Value::Null);
    assert_eq!(guest_json["viewer_faction_id"], 0);
    assert_eq!(guest_json["viewer_can_manage_members"], false);

    // 勢力主（通常応答 & 早期空応答）
    let leader_json = fetch(
        auth_headers("tok_viewer_leader"),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(leader_json["viewer_user_id"], 1);
    assert_eq!(leader_json["viewer_faction_id"], 1);
    assert_eq!(leader_json["viewer_can_manage_members"], true);

    let early_empty_json = fetch(
        auth_headers("tok_viewer_leader"),
        LogsQuery { category: None, limit: Some(10), before_id: Some(10), after_id: Some(10), scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(early_empty_json["viewer_user_id"], 1);
    assert_eq!(early_empty_json["viewer_faction_id"], 1);
    assert_eq!(early_empty_json["viewer_can_manage_members"], true);

    // 一般メンバー
    let member_json = fetch(
        auth_headers("tok_viewer_member"),
        LogsQuery { category: None, limit: Some(10), before_id: None, after_id: None, scope: None, faction_id: None, q: None, order: None },
    )
    .await;
    assert_eq!(member_json["viewer_user_id"], 2);
    assert_eq!(member_json["viewer_faction_id"], 1);
    assert_eq!(member_json["viewer_can_manage_members"], false);
}

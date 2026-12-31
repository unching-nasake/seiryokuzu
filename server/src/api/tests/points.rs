use super::super::*;
use super::helpers::{auth_headers, insert_test_user, logout_headers, test_config};
use crate::board::Board;
use crate::db::init_memory_db;
use crate::map_gen::MapGenParams;
use crate::protocol::OP_SERVER_EVENT_JSON;
use axum::http::StatusCode;

async fn response_json(resp: Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, val)
}

fn confirmed_actor_headers(token: &str, uid: i64, fid: i64) -> HeaderMap {
    let mut h = logout_headers(token);
    h.insert(
        "x-expected-user-id",
        HeaderValue::from_str(&uid.to_string()).unwrap(),
    );
    h.insert(
        "x-expected-faction-id",
        HeaderValue::from_str(&fid.to_string()).unwrap(),
    );
    h
}

fn restart_points(state: Arc<AppState>) -> Arc<AppState> {
    let next = Arc::new(AppState::new(test_config(), state.pool.clone(),
        Board::from_terrain(50, 50, &vec![1u8; 2500]), MapGenParams::default_with_seed(1), 1));
    *next.phase_override.write() = Some(SeasonPhase::Active);
    next
}

async fn setup_points_api_state() -> (Arc<AppState>, i64, i64, i64, i64) {
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_leader_a = insert_test_user(&state.pool, "leader_a", "tok_la").await;
    let uid_member_a = insert_test_user(&state.pool, "member_a", "tok_ma").await;
    let uid_leader_b = insert_test_user(&state.pool, "leader_b", "tok_lb").await;
    let uid_guest = insert_test_user(&state.pool, "guest_u", "tok_gu").await;

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, points, ap_grant_cooldown_ticks, created_at)
         VALUES (1, 1, 'Alpha', 1, ?, 2, 1, 0, 1, 500, 0, '2026'),
                (2, 1, 'Beta', 2, ?, 2, 1, 0, 1, 10, 0, '2026')",
    )
    .bind(uid_leader_a)
    .bind(uid_leader_b)
    .execute(&state.pool)
    .await
    .unwrap();

    for (uid, fid) in [(uid_leader_a, 1i64), (uid_member_a, 1), (uid_leader_b, 2)] {
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, '2026')",
        )
        .bind(fid)
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    (state, uid_leader_a, uid_member_a, uid_leader_b, uid_guest)
}

#[tokio::test]
async fn legacy_grant_ap_returns_410_gone() {
    let (status, body) = response_json(grant_faction_ap().await).await;
    assert_eq!(status, StatusCode::GONE);
    assert_eq!(body["code"], "legacy_grant_ap_removed");
}

#[tokio::test]
async fn legacy_refill_all_ap_returns_410_gone_for_new_op_and_replays_saved_op() {
    let (state, uid_leader_a, uid_member_a, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    sqlx::query("UPDATE factions SET points = 150000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 25 WHERE id = ?")
        .bind(uid_leader_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 40 WHERE id = ?")
        .bind(uid_member_a)
        .execute(&state.pool)
        .await
        .unwrap();

    // 旧経路への新規操作（IDなし・未保存IDとも）は 410 Gone で副作用なし
    let (st_no_id, body_no_id) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_no_id, StatusCode::GONE);
    assert_eq!(body_no_id["code"], "legacy_refill_all_ap_removed");

    let mut h_unsaved = logout_headers("tok_la");
    h_unsaved.insert("x-idempotency-key", HeaderValue::from_static("legacy-unsaved-1"));
    let (st_unsaved, body_unsaved) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_unsaved,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_unsaved, StatusCode::GONE);
    assert_eq!(body_unsaved["code"], "legacy_refill_all_ap_removed");

    let (pts_after, cd_after): (i64, i64) =
        sqlx::query_as("SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((pts_after, cd_after), (150_000, 0));
    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid_leader_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 25);

    // 既存の保存済み旧操作IDは引き続き照会可能
    let req_hash = canonical_request_hash("refill_all_ap:1:100000");
    let saved = serde_json::json!({
        "ok": true,
        "spent_points": 100_000,
        "remaining_points": 50_000,
        "effective_max_ap": 100,
        "member_count": 2,
        "cooldown_ticks": 10,
    });
    sqlx::query(
        "INSERT INTO point_mutation_ops (season_id, faction_id, actor_user_id, op_kind, op_id, request_hash, response_json, created_at)
         VALUES (1, 1, ?, 'refill_all_ap', 'legacy-saved-1', ?, ?, '2026')",
    )
    .bind(uid_leader_a)
    .bind(&req_hash)
    .bind(saved.to_string())
    .execute(&state.pool)
    .await
    .unwrap();

    let mut h_saved = logout_headers("tok_la");
    h_saved.insert("x-idempotency-key", HeaderValue::from_static("legacy-saved-1"));
    h_saved.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_saved, body_saved) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_saved,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_saved, StatusCode::OK);
    assert_eq!(body_saved, saved);
}

#[tokio::test]
async fn distribute_faction_ap_validates_role_conditions_floor_division_caps_and_idempotency() {
    let (state, uid_leader_a, uid_member_a, _, _) = setup_points_api_state().await;
    let version = state.recording_version(1);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 3人目（オフライン想定）を追加
    let uid_member_offline = insert_test_user(&state.pool, "member_off", "tok_mo").await;
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = ?")
        .bind(uid_member_offline)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, ?, 0, '2026')",
    )
    .bind(uid_member_offline)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut ap_cfg = state.current_ap_config();
    ap_cfg.max_ap = 2_000;
    ap_cfg.refill_min = 10;
    ap_cfg.refill_max = 100;
    ap_cfg.endgame_ap_multiplier = 3.0; // 終盤倍率があっても購入量範囲に影響しない
    *state.ap_config.write() = ap_cfg;

    let mut rules = state.current_game_rules();
    rules.point_ap_distribution_cost = 10_000;
    rules.point_ap_distribution_ticks = 100;
    rules.point_ap_grant_cooldown_ticks = 10;
    *state.game_rules.write() = rules;

    // 1人目: 100（+1810 -> 1910）、2人目: 1500（+1810 -> 上限2000で500だけ付与）、3人目(オフライン): 2500（上限超過は減らさない）
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?").bind(uid_leader_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap = 1500 WHERE id = ?").bind(uid_member_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap = 2500 WHERE id = ?").bind(uid_member_offline).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET points = 10000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    let base_payload = || DistributeFactionApPayload {
        expected_cost: Some(10_000),
        expected_refill_min: Some(10),
        expected_refill_max: Some(100),
        expected_distribution_ticks: Some(100),
        expected_member_count: Some(3),
        expected_cooldown_ticks: Some(10),
    };

    // 操作ID必須（欠落時は 400）
    let (st_no_key, _) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            logout_headers("tok_la"),
            1,
            base_payload(),
            |_, _, _| 5_431,
        )
        .await,
    )
    .await;
    assert_eq!(st_no_key, StatusCode::BAD_REQUEST);

    // 一般メンバーは 403
    let mut h_ma = logout_headers("tok_ma");
    h_ma.insert("x-idempotency-key", HeaderValue::from_static("dist-ma-1"));
    let (st_ma, _) = response_json(
        distribute_faction_ap_with_sampler(addr, Arc::clone(&state), h_ma, 1, base_payload(), |_, _, _| 5_431).await,
    )
    .await;
    assert_eq!(st_ma, StatusCode::FORBIDDEN);

    // 確認後の価格変更 -> 409 point_distribution_cost_changed、消費なし
    let mut h_bad_cost = logout_headers("tok_la");
    h_bad_cost.insert("x-idempotency-key", HeaderValue::from_static("dist-bad-cost"));
    let (st_bc, b_bc) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_bad_cost,
            1,
            DistributeFactionApPayload { expected_cost: Some(9_000), ..base_payload() },
            |_, _, _| 5_431,
        )
        .await,
    )
    .await;
    assert_eq!(st_bc, StatusCode::CONFLICT);
    assert_eq!(b_bc["code"], "point_distribution_cost_changed");

    // 確認後の範囲変更 -> 409 point_distribution_range_changed、消費なし
    let mut h_bad_range = logout_headers("tok_la");
    h_bad_range.insert("x-idempotency-key", HeaderValue::from_static("dist-bad-range"));
    let (st_br, b_br) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_bad_range,
            1,
            DistributeFactionApPayload { expected_refill_max: Some(50), ..base_payload() },
            |_, _, _| 5_431,
        )
        .await,
    )
    .await;
    assert_eq!(st_br, StatusCode::CONFLICT);
    assert_eq!(b_br["code"], "point_distribution_range_changed");

    let mut stale = logout_headers("tok_la");
    stale.insert("x-idempotency-key", HeaderValue::from_static("dist-old-cooldown"));
    state.game_rules.write().point_ap_grant_cooldown_ticks = 1000;
    let rejected = distribute_faction_ap_with_sampler(
        addr, Arc::clone(&state), stale, 1,
        DistributeFactionApPayload { expected_cooldown_ticks: Some(0), ..base_payload() },
        |_, _, _| panic!("待機変更時に抽選しない"),
    ).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    state.game_rules.write().point_ap_grant_cooldown_ticks = 10;

    // 確認後の人数変更 -> 409 point_distribution_members_changed、消費なし
    let mut h_bad_mem = logout_headers("tok_la");
    h_bad_mem.insert("x-idempotency-key", HeaderValue::from_static("dist-bad-mem"));
    let (st_bm, b_bm) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_bad_mem,
            1,
            DistributeFactionApPayload { expected_member_count: Some(2), ..base_payload() },
            |_, _, _| 5_431,
        )
        .await,
    )
    .await;
    assert_eq!(st_bm, StatusCode::CONFLICT);
    assert_eq!(b_bm["code"], "point_distribution_members_changed");

    // 正常実行（5,431 ÷ 3 = 1,810 余り1破棄、上限超過分は再配分せず、既存超過は削らない）
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let (user_tx, mut user_rx) = tokio::sync::mpsc::channel(16);
    let conn_id = state.register_ws_user_sender(uid_leader_a, "tok_la".to_string(), user_tx);
    let draw_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let draw_calls_1 = Arc::clone(&draw_calls);

    let (full_tx, mut full_rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(uid_member_offline, "tok_mo".to_string(), full_tx);
    let mut h_ok = logout_headers("tok_la");
    h_ok.insert("x-idempotency-key", HeaderValue::from_static("dist-ok-1"));
    let (st_ok, body_ok) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_ok.clone(),
            1,
            base_payload(),
            move |min_r, max_r, ticks| {
                assert_eq!((min_r, max_r, ticks), (10, 100, 100));
                draw_calls_1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                5_431
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "body_ok={body_ok}");
    assert_eq!(state.recording_version(1), version);
    assert_eq!(body_ok["distributed"], true);
    assert_eq!(body_ok["spent_points"], 10_000);
    assert_eq!(body_ok["remaining_points"], 0);
    assert_eq!(body_ok["drawn_total_ap"], 5_431);
    assert_eq!(body_ok["member_count"], 3);
    assert_eq!(body_ok["per_member_ap"], 1_810);
    assert_eq!(body_ok["actual_total_ap"], 2_310); // 1810 + 500 + 0
    assert_eq!(body_ok["cooldown_ticks"], 10);
    assert_eq!(draw_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    let leader_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?").bind(uid_leader_a).fetch_one(&state.pool).await.unwrap();
    let member_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?").bind(uid_member_a).fetch_one(&state.pool).await.unwrap();
    let off_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?").bind(uid_member_offline).fetch_one(&state.pool).await.unwrap();
    assert_eq!((leader_ap, member_ap, off_ap), (1_910, 2_000, 2_500));

    let mut saw_ap_sync = false;
    while let Ok(frame) = user_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "ap_synced" {
                assert_eq!(ev["ap"], 1_910);
                assert!(ev["ap_version"].as_u64().unwrap_or(0) > 0);
                saw_ap_sync = true;
            }
        }
    }
    state.unregister_ws_user_sender(uid_leader_a, conn_id);
    assert!(saw_ap_sync);
    assert!(take_history_notice(&mut full_rx));

    let mut saw_pts_ev = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_points_updated" && ev["faction_id"] == 1 {
                saw_pts_ev = true;
            }
        }
    }
    assert!(saw_pts_ev);

    let state = restart_points(state);
    // 価格・人数・CD状態が変わった後に同一操作IDで再送しても再抽選・二重課金せず保存済み結果を返す
    state.game_rules.write().point_ap_grant_cooldown_ticks = 1000;
    state.game_rules.write().point_ap_distribution_cost = 50_000;
    sqlx::query("UPDATE factions SET ap_grant_cooldown_ticks = 0, points = 100000 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let draw_calls_2 = Arc::clone(&draw_calls);
    let (st_rep, body_rep) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_ok,
            1,
            base_payload(),
            move |_, _, _| {
                draw_calls_2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                9_999
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_rep, StatusCode::OK);
    assert_eq!(body_rep, body_ok);
    assert_eq!(draw_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // check-only 未処理IDは 404 point_op_not_found
    let mut h_miss = logout_headers("tok_la");
    h_miss.insert("x-idempotency-key", HeaderValue::from_static("dist-never-sent"));
    h_miss.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_miss, body_miss) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_miss,
            1,
            DistributeFactionApPayload { expected_cost: Some(50_000), ..base_payload() },
            |_, _, _| 5_000,
        )
        .await,
    )
    .await;
    assert_eq!(st_miss, StatusCode::NOT_FOUND);
    assert_eq!(body_miss["code"], "point_op_not_found");
}

#[tokio::test]
async fn distribute_check_only_cancels_late_original_purchase_preventing_double_charge() {
    let (state, uid_leader_a, uid_member_a, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12359".parse().unwrap();

    // 待機0・AP空き十分・残高2回分（20,000pt）の条件を作る
    {
        let mut rules = state.game_rules.write();
        rules.point_ap_distribution_cost = 10_000;
        rules.point_ap_distribution_ticks = 100;
        rules.point_ap_grant_cooldown_ticks = 0;
    }
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.max_ap = 20_000;
        ap_cfg.refill_min = 10;
        ap_cfg.refill_max = 50;
    }
    sqlx::query("UPDATE users SET ap = 0 WHERE id IN (?, ?)")
        .bind(uid_leader_a)
        .bind(uid_member_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 20000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    let base_payload = || DistributeFactionApPayload {
        expected_cost: Some(10_000),
        expected_refill_min: Some(10),
        expected_refill_max: Some(50),
        expected_distribution_ticks: Some(100),
        expected_member_count: Some(2),
        expected_cooldown_ticks: None,
    };

    // 1) 購入Aを排他取得前でゲート保留する
    let (a_ready_tx, a_ready_rx) = tokio::sync::oneshot::channel::<()>();
    let (a_release_tx, a_release_rx) = tokio::sync::oneshot::channel::<()>();
    let draw_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state_a = Arc::clone(&state);
    let draw_calls_a = Arc::clone(&draw_calls);
    let handle_a = tokio::spawn(async move {
        let mut h_a = logout_headers("tok_la");
        h_a.insert("x-idempotency-key", HeaderValue::from_static("dist-race-a"));
        let _ = a_ready_tx.send(());
        let _ = a_release_rx.await;
        response_json(
            distribute_faction_ap_with_sampler(
                addr,
                state_a,
                h_a,
                1,
                base_payload(),
                move |_, _, _| {
                    draw_calls_a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    4_000
                },
            )
            .await,
        )
        .await
    });
    a_ready_rx.await.unwrap();

    // 2) 購入Aより先に照会（check_only）が到達 → 404 かつ取消トゥームストーン永続化
    let mut h_check = logout_headers("tok_la");
    h_check.insert("x-idempotency-key", HeaderValue::from_static("dist-race-a"));
    h_check.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_chk, body_chk) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_check.clone(),
            1,
            base_payload(),
            |_, _, _| 4_000,
        )
        .await,
    )
    .await;
    assert_eq!(st_chk, StatusCode::NOT_FOUND, "resp={body_chk}");
    assert_eq!(body_chk["code"], "point_op_not_found");
    assert_eq!(body_chk["cancelled"], true);

    // 3) ユーザーが新ID Bで再確認購入 → 1回だけ成功
    let mut h_b = logout_headers("tok_la");
    h_b.insert("x-idempotency-key", HeaderValue::from_static("dist-race-b"));
    let draw_calls_b = Arc::clone(&draw_calls);
    let (st_b, body_b) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_b.clone(),
            1,
            base_payload(),
            move |_, _, _| {
                draw_calls_b.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                4_000
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_b, StatusCode::OK, "resp={body_b}");
    assert_eq!(body_b["spent_points"], 10_000);
    assert_eq!(body_b["remaining_points"], 10_000);

    // 4) 遅着した購入Aを解放 → 取消済みのため 409 で拒否され二重購入は起きない
    a_release_tx.send(()).unwrap();
    let (st_a, body_a) = handle_a.await.unwrap();
    assert_eq!(st_a, StatusCode::CONFLICT, "resp={body_a}");
    assert_eq!(body_a["code"], "point_op_cancelled");
    assert_eq!(draw_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let pts_after: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap_leader: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid_leader_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts_after, 10_000);
    assert_eq!(ap_leader, 2_000);

    // 5) 凍結後の既存確定結果B照会は引き続き再生でき、価格改定後の新規IDは拒否される
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let mut h_b_check = h_b;
    h_b_check.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_b_rep, body_b_rep) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_b_check,
            1,
            base_payload(),
            |_, _, _| 9_999,
        )
        .await,
    )
    .await;
    assert_eq!(st_b_rep, StatusCode::OK, "resp={body_b_rep}");
    assert_eq!(body_b_rep, body_b);

    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().point_ap_distribution_cost = 15_000;
    let mut h_c = logout_headers("tok_la");
    h_c.insert("x-idempotency-key", HeaderValue::from_static("dist-race-c"));
    let (st_c, _) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_c,
            1,
            base_payload(),
            |_, _, _| 4_000,
        )
        .await,
    )
    .await;
    assert_eq!(st_c, StatusCode::CONFLICT);
}

#[tokio::test]
async fn distribute_faction_ap_zero_actual_skips_charge_cooldown_and_saves_result() {
    let (state, uid_leader_a, uid_member_a, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();

    let mut ap_cfg = state.current_ap_config();
    ap_cfg.max_ap = 100;
    ap_cfg.refill_min = 10;
    ap_cfg.refill_max = 50;
    *state.ap_config.write() = ap_cfg;
    state.game_rules.write().point_ap_distribution_cost = 10_000;

    // 全員上限到達（100, 120）
    sqlx::query("UPDATE users SET ap = 100 WHERE id = ?").bind(uid_leader_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap = 120 WHERE id = ?").bind(uid_member_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET points = 20000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    let payload = || DistributeFactionApPayload {
        expected_cost: Some(10_000),
        expected_refill_min: Some(10),
        expected_refill_max: Some(50),
        expected_distribution_ticks: Some(100),
        expected_member_count: Some(2),
        expected_cooldown_ticks: None,
    };
    let mut h_op = logout_headers("tok_la");
    h_op.insert("x-idempotency-key", HeaderValue::from_static("dist-zero-1"));
    let draws = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let draws_1 = Arc::clone(&draws);

    let (st1, b1) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_op.clone(),
            1,
            payload(),
            move |_, _, _| {
                draws_1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                2_000
            },
        )
        .await,
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "b1={b1}");
    assert_eq!(b1["distributed"], false);
    assert_eq!(b1["reason"], "all_members_full");
    assert_eq!(b1["spent_points"], 0);
    assert_eq!(b1["actual_total_ap"], 0);
    assert_eq!(b1["cooldown_ticks"], 0);
    assert_eq!(draws.load(std::sync::atomic::Ordering::SeqCst), 1);

    let (pts, cd): (i64, i64) =
        sqlx::query_as("SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((pts, cd), (20_000, 0));

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 0);

    // メンバーの AP が減った後でも、同一操作IDの再送では引き直さず保存済みの実配布0結果を返す
    sqlx::query("UPDATE users SET ap = 0 WHERE id = ?").bind(uid_leader_a).execute(&state.pool).await.unwrap();
    let draws_2 = Arc::clone(&draws);
    let (st2, b2) = response_json(
        distribute_faction_ap_with_sampler(
            addr,
            Arc::clone(&state),
            h_op,
            1,
            payload(),
            move |_, _, _| {
                draws_2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                3_000
            },
        )
        .await,
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(b2, b1);
    assert_eq!(draws.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn distribute_faction_ap_rejects_missing_or_invalid_expected_fields() {
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12355".parse().unwrap();
    sqlx::query("UPDATE factions SET points = 10000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let base_payload = || DistributeFactionApPayload {
        expected_cost: Some(10_000),
        expected_refill_min: Some(10),
        expected_refill_max: Some(50),
        expected_distribution_ticks: Some(100),
        expected_member_count: Some(2),
        expected_cooldown_ticks: None,
    };
    for (key, bad_payload) in [
        ("dist-miss-min", DistributeFactionApPayload { expected_refill_min: None, ..base_payload() }),
        ("dist-miss-max", DistributeFactionApPayload { expected_refill_max: None, ..base_payload() }),
        ("dist-miss-cost", DistributeFactionApPayload { expected_cost: None, ..base_payload() }),
        ("dist-miss-ticks", DistributeFactionApPayload { expected_distribution_ticks: None, ..base_payload() }),
        ("dist-miss-mem", DistributeFactionApPayload { expected_member_count: None, ..base_payload() }),
        ("dist-inv-range", DistributeFactionApPayload { expected_refill_min: Some(60), expected_refill_max: Some(50), ..base_payload() }),
    ] {
        let mut h = logout_headers("tok_la");
        h.insert("x-idempotency-key", HeaderValue::from_str(key).unwrap());
        let (st, _) = response_json(
            distribute_faction_ap_with_sampler(
                addr,
                Arc::clone(&state),
                h,
                1,
                bad_payload,
                |_, _, _| panic!("欠損・不正時は抽選されないべき"),
            )
            .await,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "key={key}");
    }
    let (pts, cd): (i64, i64) =
        sqlx::query_as("SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((pts, cd), (10_000, 0));
}

#[test]
fn ap_distribution_range_and_sampler_include_both_endpoints() {
    use rand::SeedableRng;
    assert_eq!(crate::board::ap_distribution_range(10, 50, 100), (1_000, 5_000));
    assert_eq!(crate::board::ap_distribution_range(10, 100, 100), (1_000, 10_000));
    // 最小・最大の両端が出ることを確認（狭い範囲 10..=11, T=1 -> 10 or 11）
    let mut rng = rand::rngs::StdRng::seed_from_u64(42);
    let mut seen_min = false;
    let mut seen_max = false;
    for _ in 0..64 {
        let v = crate::board::sample_ap_distribution_total_with_rng(10, 11, 1, &mut rng);
        assert!((10..=11).contains(&v));
        if v == 10 { seen_min = true; }
        if v == 11 { seen_max = true; }
    }
    assert!(seen_min && seen_max, "一様抽選は両端を含むべき");
}

#[tokio::test]
async fn send_request_respond_cancel_and_diplomacy_point_proposals() {
    let (state, payer, _, requester, guest) = setup_points_api_state().await;
    let version = state.recording_version(1);
    let addr: SocketAddr = "127.0.0.1:12346".parse().unwrap();

    // 一般メンバーは送金 403
    let (status, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ma"),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 自勢力は 400
    let (status, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 残高不足は 409（双方の残高は不変）
    let (status, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 999,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (a_pts, b_pts): (i64, i64) =
        sqlx::query_as("SELECT (SELECT points FROM factions WHERE id=1), (SELECT points FROM factions WHERE id=2)")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((a_pts, b_pts), (500, 10));

    // 滅亡勢力への送金は 409
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, is_extinct, created_at)
         VALUES (3, 1, 'Dead', 3, 0, 1, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let (status, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Json(PointTransferPayload {
                target_faction_id: 3,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 正常送金 Alpha -> Beta (50)
    let mut events = state.broadcast_tx.subscribe();
    let (status, body) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 50,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(state.recording_version(1), version);
    assert_eq!(body["remaining_points"], 450);
    let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(event["affected_faction_ids"], serde_json::json!([1, 2]));
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(b_pts, 60);

    // Beta から Alpha へ 1000 ポイント要求
    let (status, body) = response_json(
        request_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 1000,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let prop_id = body["id"].as_i64().unwrap();

    // 重複要求は 409
    let (status, _) = response_json(
        request_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 滅亡確定から物理削除までの間も、当事者一覧に要求を出さない。
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=2").execute(&state.pool).await.unwrap();
    let (status, hidden) = response_json(
        get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), auth_headers("tok_la")).await,
    ).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hidden["point_proposals"], serde_json::json!([]));
    sqlx::query("UPDATE factions SET is_extinct=0 WHERE id=2").execute(&state.pool).await.unwrap();

    // GET /api/diplomacy: 当事勢力は見えるが、未ログイン・無所属は空配列
    let (status, dip_a) = response_json(
        get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), auth_headers("tok_la")).await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dip_a["point_proposals"].as_array().unwrap().len(), 1);
    assert_eq!(dip_a["point_proposals"][0]["from_faction_name"], "Alpha");
    assert_eq!(dip_a["point_proposals"][0]["to_faction_name"], "Beta");
    assert_eq!(dip_a["point_proposals"][0]["amount"], 1000);

    let (_, dip_guest) = response_json(
        get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), auth_headers("tok_gu")).await,
    )
    .await;
    assert_eq!(dip_guest["point_proposals"].as_array().unwrap().len(), 0);
    let (_, dip_anon) = response_json(
        get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new()).await,
    )
    .await;
    assert_eq!(dip_anon["point_proposals"].as_array().unwrap().len(), 0);

    let (history, _) = crate::db::list_user_notifications(
        &state.pool, state.current_season_id(), payer, 20,
    ).await.unwrap();
    assert!(history.iter().any(|row| row.action_kind.as_deref() == Some("point_request")
        && row.proposal_id == Some(prop_id) && !row.read));

    // Alpha の残高(450) < 1000 のため承認は 409 で提案は保持される
    let (status, _) = response_json(
        respond_point_proposal(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(prop_id),
            Json(PointProposalRespondPayload { accept: true }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM point_transfer_proposals WHERE id = ?")
        .bind(prop_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(kept, 1, "残高不足時は提案を削除せず保持する必要がある");

    let listen = |uid, token: &str| {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        state.register_ws_user_sender(uid, token.to_string(), tx);
        rx
    };
    let mut listeners = [listen(payer, "tok_la"), listen(requester, "tok_lb"), listen(guest, "tok_gu")];
    let mut assert_notices = |expected: [usize; 3]| {
        for (rx, count) in listeners.iter_mut().zip(expected) {
            let mut actual = 0;
            while let Ok(frame) = rx.try_recv() {
                if frame.first() != Some(&OP_SERVER_EVENT_JSON) { continue; }
                let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if event["type"] == "point_request_notice" {
                    assert_eq!(event, serde_json::json!({"type":"point_request_notice"}));
                    actual += 1;
                }
            }
            assert_eq!(actual, count);
        }
    };

    // 残高を充足させると承認成功＆送金＆提案削除
    let mut accepted_events = state.broadcast_tx.subscribe();
    sqlx::query("UPDATE factions SET points = 1200 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let (status, body) = response_json(
        respond_point_proposal(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(prop_id),
            Json(PointProposalRespondPayload { accept: true }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let (a_pts, b_pts): (i64, i64) =
        sqlx::query_as("SELECT (SELECT points FROM factions WHERE id=1), (SELECT points FROM factions WHERE id=2)")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_notices([1, 1, 0]);
    assert_eq!((a_pts, b_pts), (200, 1060));
    let accepted: serde_json::Value =
        serde_json::from_slice(&accepted_events.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(accepted["affected_faction_ids"], serde_json::json!([1, 2]));
    let remaining_props: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM point_transfer_proposals")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(remaining_props, 0);

    // 却下フロー（同一IPの10 req/sec制限を避けるため別アドレスを使う）
    let addr2: SocketAddr = "127.0.0.2:12346".parse().unwrap();
    let (_, req2) = response_json(
        request_faction_points(
            ConnectInfo(addr2),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 50,
            }),
        )
        .await,
    )
    .await;
    assert_notices([1, 0, 0]);
    let prop2 = req2["id"].as_i64().unwrap();
    let (status, _) = response_json(
        respond_point_proposal(
            ConnectInfo(addr2),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(prop2),
            Json(PointProposalRespondPayload { accept: false }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_notices([1, 1, 0]);
    let cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM point_transfer_proposals")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cnt2, 0);

    for title in ["ポイント要求承認", "ポイント要求却下"] {
        for (uid, expected) in [(payer, vec![true]), (requester, vec![false]), (guest, vec![])] {
            let reads: Vec<bool> = sqlx::query_scalar(
                "SELECT is_read FROM user_notifications WHERE user_id = ? AND title = ?",
            ).bind(uid).bind(title).fetch_all(&state.pool).await.unwrap();
            assert_eq!(reads, expected);
        }
    }

    // 取消フロー（支払元は 403、要求元は 200）
    let (_, req3) = response_json(
        request_faction_points(
            ConnectInfo(addr2),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Json(PointTransferPayload {
                target_faction_id: 1,
                amount: 30,
            }),
        )
        .await,
    )
    .await;
    let prop3 = req3["id"].as_i64().unwrap();
    let (status, _) = response_json(
        cancel_point_proposal(
            ConnectInfo(addr2),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(prop3),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = response_json(
        cancel_point_proposal(
            ConnectInfo(addr2),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Path(prop3),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn ceasefire_point_transfer_validation_and_detail_preview() {
    use crate::db::ceasefire_terms::{
        format_terms_brief, validate_terms_structure, CeasefireTerm, CeasefireTermInput,
    };

    // 構造検証: 非当事国・0以下・重複2件を拒否
    assert!(validate_terms_structure(
        1,
        2,
        &[CeasefireTermInput::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 3,
            amount: 10,
        }],
        50,
        50,
    )
    .is_err());
    assert!(validate_terms_structure(
        1,
        2,
        &[CeasefireTermInput::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 2,
            amount: 0,
        }],
        50,
        50,
    )
    .is_err());
    assert!(validate_terms_structure(
        1,
        2,
        &[
            CeasefireTermInput::PointTransfer {
                from_faction_id: 1,
                to_faction_id: 2,
                amount: 10,
            },
            CeasefireTermInput::PointTransfer {
                from_faction_id: 2,
                to_faction_id: 1,
                amount: 5,
            },
        ],
        50,
        50,
    )
    .is_err());

    let mut names = std::collections::HashMap::new();
    names.insert(1, "Alpha".to_string());
    names.insert(2, "Beta".to_string());
    let brief = format_terms_brief(
        &[CeasefireTerm::PointTransfer {
            from_faction_id: 2,
            to_faction_id: 1,
            amount: 120,
        }],
        &names,
    );
    assert!(brief.contains("Beta→Alpha 120"));

    // propose -> get detail (残高不足でも can_accept は true) -> respond(accept=true)
    let (state, uid_leader_a, _, uid_leader_b, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // Beta は現在 10P しかない状態で 50P 支払う条件の停戦を Alpha が提案
    let (status, prop_body) = response_json(
        propose_ceasefire(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            confirmed_actor_headers("tok_la", uid_leader_a, 1),
            Json(CeasefireProposePayload {
                expected_war: Some((None, "2026".into())),
                target_faction_id: 2,
                terms: vec![CeasefireTermInput::PointTransfer {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    amount: 50,
                }],
                terms_display_version: None, counter_proposal_id: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={prop_body}");
    let pid = prop_body["id"].as_i64().unwrap();

    let (status, detail) = response_json(
        get_ceasefire_proposal(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            auth_headers("tok_lb"),
            Path(pid),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "detail={detail}");
    assert_eq!(detail["can_accept"], true);
    assert_eq!(detail["terms"][0]["kind"], "point_transfer");
    assert_eq!(detail["terms"][0]["current_points"], 10);
    assert_eq!(detail["terms"][0]["fulfillable"], false);
    assert!(detail["terms"][0]["block_reason"].as_str().is_some());

    let terms_ver = detail["terms_version"].as_str().unwrap().to_string();
    // 旧タブ（2772fd9 等: terms_display_version なし）は有効な terms_version でも拒否し、状態を変更しない
    let (status, old_tab_body) = response_json(
        respond_ceasefire(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            confirmed_actor_headers("tok_lb", uid_leader_b, 2),
            Path(pid),
            Json(CeasefireRespondPayload {
                accept: true,
                expected_proposal_id: Some(pid),
                expected_terms_version: Some(terms_ver.clone()),
                terms_display_version: None,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "old_tab={old_tab_body}");
    assert_eq!(old_tab_body["code"], "client_upgrade_required");
    assert!(old_tab_body["error"]
        .as_str()
        .unwrap_or_default()
        .contains("再読み込み"));

    // 賠償表示非対応の旧表示版（1）も拒否
    let (status, v1_tab_body) = response_json(
        respond_ceasefire(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            confirmed_actor_headers("tok_lb", uid_leader_b, 2),
            Path(pid),
            Json(CeasefireRespondPayload {
                accept: true,
                expected_proposal_id: Some(pid),
                expected_terms_version: Some(terms_ver.clone()),
                terms_display_version: Some(1),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "v1_tab={v1_tab_body}");
    assert_eq!(v1_tab_body["code"], "client_upgrade_required");

    // 提案・戦争・残高・予約が一切変更されていないことを確認
    let prop_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
            .bind(pid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(prop_count, 1);
    let sched_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = 1 AND sender = 1 AND recipient = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(sched_count, 0);
    let war_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1 AND faction_a = 1 AND faction_b = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_count, 1);
    let pts_a: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let pts_b: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!((pts_a, pts_b), (500, 10));

    // 新版タブ（表示対応版あり）は承認できる
    let (status, resp_body) = response_json(
        respond_ceasefire(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            confirmed_actor_headers("tok_lb", uid_leader_b, 2),
            Path(pid),
            Json(CeasefireRespondPayload {
                accept: true,
                expected_proposal_id: Some(pid),
                expected_terms_version: Some(terms_ver),
                terms_display_version: Some(
                    crate::api::diplomacy::CEASEFIRE_TERMS_DISPLAY_VERSION_POINT_TRANSFER,
                ),
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "resp={resp_body}");
}

fn take_history_notice(rx: &mut tokio::sync::mpsc::Receiver<axum::body::Bytes>) -> bool {
    let mut count = 0;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "point_request_notice" { count += 1; }
        }
    }
    assert!(count <= 1);
    count == 1
}

#[tokio::test]
async fn send_is_idempotent_per_operation_id() {
    let (state, _, _, recipient, guest) = setup_points_api_state().await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(recipient, "tok_lb".into(), tx);
    let (tx, mut unrelated) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(guest, "tok_gu".into(), tx);
    let addr: SocketAddr = "127.0.0.5:12348".parse().unwrap();

    sqlx::query("UPDATE factions SET points=300 WHERE id=1").execute(&state.pool).await.unwrap();
    // 送金: 同一 ID 再送は再引落ししない、別 ID は意図的な追加送金として通る
    let mut h_send1 = logout_headers("tok_la");
    h_send1.insert("x-idempotency-key", HeaderValue::from_static("op-send-1"));
    let (ss1, sb1) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_send1.clone(),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 100,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss1, StatusCode::OK);
    assert_eq!(sb1["remaining_points"], 200);
    let b_pts_after_first: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let notif_count_after_first: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント送金'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_pts_after_first, 110);
    assert!(notif_count_after_first > 0);
    assert!(take_history_notice(&mut rx));
    assert!(!take_history_notice(&mut unrelated));

    let state = restart_points(state);
    let mut check = h_send1.clone();
    check.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (ss2, sb2) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            check,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 100,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM point_mutation_ops").fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(ss2, StatusCode::OK);
    assert_eq!(sb2, sb1);
    let b_pts_after_replay: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let notif_count_after_replay: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント送金'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_pts_after_replay, b_pts_after_first);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT points FROM factions WHERE id=1").fetch_one(&state.pool).await.unwrap(), 200);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM point_mutation_ops WHERE op_id='op-send-1'").fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(notif_count_after_replay, notif_count_after_first);
    assert!(!take_history_notice(&mut rx));

    let (ss_conflict, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_send1,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 40,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss_conflict, StatusCode::CONFLICT);

    let mut h_send2 = logout_headers("tok_la");
    h_send2.insert("x-idempotency-key", HeaderValue::from_static("op-send-2"));
    let (ss3, sb3) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_send2,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 100,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss3, StatusCode::OK);
    assert_eq!(sb3["remaining_points"], 100);
}

#[tokio::test]
async fn send_check_only_replays_when_frozen_or_zero_balance_and_isolates_actor() {
    let (state, _, uid_member_a, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.5:12358".parse().unwrap();

    // 1) 全額 500pt を送金して確定させる（残高は 0 になる）
    let mut h_send = logout_headers("tok_la");
    h_send.insert("x-idempotency-key", HeaderValue::from_static("op-send-frozen-1"));
    let (s1, b1) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_send.clone(),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 500,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "resp={b1}");
    assert_eq!(b1["remaining_points"], 0);

    let logs_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE category = 'diplomacy'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let notifs_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント送金'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 2) シーズンを凍結しても check_only なら確定済み結果を再生でき、残高・履歴・通知が増えない
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    let mut h_check = h_send.clone();
    h_check.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (s2, b2) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_check.clone(),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 500,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "resp={b2}");
    assert_eq!(b2, b1);

    let (a_pts, b_pts): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT points FROM factions WHERE id = 1), (SELECT points FROM factions WHERE id = 2)",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let logs_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE category = 'diplomacy'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let notifs_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント送金'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((a_pts, b_pts), (0, 510));
    assert_eq!(logs_after, logs_before);
    assert_eq!(notifs_after, notifs_before);

    // 3) 未処理IDの check_only は 404 (point_op_not_found)
    let mut h_missing = logout_headers("tok_la");
    h_missing.insert("x-idempotency-key", HeaderValue::from_static("op-send-missing"));
    h_missing.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (s3, b3) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_missing,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 500,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s3, StatusCode::NOT_FOUND, "resp={b3}");
    assert_eq!(b3["code"], "point_op_not_found");

    // 4) 同一勢力の別本人（副主）が旧本人の操作IDを照会しても再利用できない（409）
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE user_id = ?")
        .bind(uid_member_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let mut h_other = logout_headers("tok_ma");
    h_other.insert("x-idempotency-key", HeaderValue::from_static("op-send-frozen-1"));
    h_other.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (s4, _) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_other,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 500,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s4, StatusCode::CONFLICT);
}

#[tokio::test]
async fn detail_economy_shared_across_sessions() {
    use super::super::factions::get_faction_detail_with_hook as detail;
    let (state, _, _, _, _) = setup_points_api_state().await;
    let gate = Arc::new(tokio::sync::Barrier::new(30));
    let mut requests = Vec::new();
    for i in 0..30 {
        let token = format!("reader{i}");
        let uid = insert_test_user(&state.pool,&token,&token).await;
        sqlx::query("UPDATE users SET faction_id=1 WHERE id=?").bind(uid).execute(&state.pool).await.unwrap();
        let gate = gate.clone();
        requests.push(detail(state.clone(),logout_headers(&token),1,move |_| {
            let gate = gate.clone();
            async move { gate.wait().await; }
        }));
    }
    use super::super::public::{ECON_SQL, load_active_economy_diplomacy};
    // 旧経路では全員が収支キャッシュ参照前に外交を取得していた。
    ECON_SQL.scope(Default::default(), async {
        let loads = (0..30).map(|_| load_active_economy_diplomacy(&state.pool, state.current_season_id()));
        futures_util::future::try_join_all(loads).await.unwrap();
        assert_eq!(ECON_SQL.with(|n| n.get()), 90);
    }).await;
    ECON_SQL.scope(Default::default(), async {
        for response in futures_util::future::join_all(requests).await {
            assert_eq!(response.status(), StatusCode::OK);
        }
        assert_eq!(ECON_SQL.with(|n| n.get()), 3);
        assert_eq!(detail(state.clone(),logout_headers("tok_la"),1,|_|async{}).await.status(),StatusCode::OK);
        assert_eq!(ECON_SQL.with(|n| n.get()), 3);
    }).await;
    let count = || state.economy_reads.load(Ordering::Relaxed);
    assert_eq!(count(),1);
    assert_eq!(detail(state.clone(),logout_headers("tok_gu"),1,|_|async{}).await.status(),StatusCode::FORBIDDEN);
    assert_eq!(count(),1);
    for i in 0..4 {
        match i {
            0 => { state.bump_board_version_n(1); }
            1 => state.invalidate_diplomacy_cache(),
            2 => state.game_rules.write().occupied_base_upkeep += 1,
            _ => {}
        }
        let (token,fid) = if i==3 { ("tok_lb",2) } else { ("tok_la",1) };
        assert_eq!(detail(state.clone(),logout_headers(token),fid,|_|async{}).await.status(),StatusCode::OK);
        assert_eq!(count(),i+2);
    }
    state.invalidate_diplomacy_cache();
    sqlx::query("ALTER TABLE protectorates RENAME TO temporarily_unavailable")
        .execute(&state.pool).await.unwrap();
    let read = || detail(state.clone(), logout_headers("tok_la"), 1, |_| async {});
    assert_eq!(read().await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(count(), 5);
    sqlx::query("ALTER TABLE temporarily_unavailable RENAME TO protectorates")
        .execute(&state.pool).await.unwrap();
    assert_eq!(read().await.status(), StatusCode::OK);
    assert_eq!(count(), 6);
}

#[tokio::test]
async fn faction_detail_and_list_never_mix_pre_and_post_settlement_or_territory_state() {
    use super::super::factions::get_faction_detail_with_hook;
    use super::super::public::list_factions_with_hook;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (state, _, _, _, _) = setup_points_api_state().await;
    {
        let mut rules = state.game_rules.write();
        rules.point_settlement_interval_ticks = 2;
    }
    state.point_settlement_elapsed_ticks.store(1, Ordering::Release);
    sqlx::query("UPDATE factions SET points = 100, territory_count = 1, core_count = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut board = state.board.write();
        let idx = 2 * board.width + 2;
        board.cells[idx] = crate::board::Cell {
            terrain: 1,
            color_id: 1,
            layers: 1,
            flags: 1,
            faction_id: 1,
            old_core_faction: 0,
        };
        board.cell_development[idx] = 2;
    }

    // 1) 勢力詳細: DB読取直後に盤面差分なし決算が確定 -> 旧残高(100)+新決算待ち(2)を返さず再集計して整合200を返す
    let detail_attempts = Arc::new(AtomicUsize::new(0));
    let state_hook = Arc::clone(&state);
    let attempts_hook = Arc::clone(&detail_attempts);
    let (st_det, body_det) = response_json(
        get_faction_detail_with_hook(
            Arc::clone(&state),
            logout_headers("tok_la"),
            1,
            move |attempt| {
                let st = Arc::clone(&state_hook);
                let cnt = Arc::clone(&attempts_hook);
                async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        // 盤面差分なし（snapshot_version 不変）の決算確定を模擬
                        sqlx::query("UPDATE factions SET points = 300 WHERE id = 1")
                            .execute(&st.pool)
                            .await
                            .unwrap();
                        st.point_settlement_elapsed_ticks.store(0, Ordering::Release);
                        st.invalidate_factions_cache();
                    }
                }
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_det, StatusCode::OK, "body={body_det}");
    assert_eq!(detail_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(state.economy_reads.swap(0, Ordering::SeqCst), 1);
    assert_eq!(body_det["points"], 300);
    assert_eq!(body_det["next_point_settlement_in_ticks"], 2);

    // 2) 勢力詳細: 競合が継続する場合は矛盾200ではなく 503 を返す
    let state_hook2 = Arc::clone(&state);
    let (st_det_503, _) = response_json(
        get_faction_detail_with_hook(
            Arc::clone(&state),
            logout_headers("tok_la"),
            1,
            move |_| {
                let st = Arc::clone(&state_hook2);
                async move {
                    st.invalidate_factions_cache();
                }
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_det_503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.economy_reads.swap(0, Ordering::SeqCst), 0);

    // 3) 公開一覧: SQL読取と盤面コピーの間で領土が変わる -> 再集計してSQLと盤面収支が一致した200を返す
    state.invalidate_factions_cache();
    let list_attempts = Arc::new(AtomicUsize::new(0));
    let state_list_hook = Arc::clone(&state);
    let list_attempts_hook = Arc::clone(&list_attempts);
    let (st_list, body_list) = response_json(
        list_factions_with_hook(
            Arc::clone(&state),
            std::time::Duration::from_secs(60),
            move |attempt| {
                let st = Arc::clone(&state_list_hook);
                let cnt = Arc::clone(&list_attempts_hook);
                async move {
                    cnt.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        {
                            let mut board = st.board.write();
                            let idx2 = 2 * board.width + 3;
                            board.cells[idx2] = crate::board::Cell {
                                terrain: 1,
                                color_id: 1,
                                layers: 1,
                                flags: 1,
                                faction_id: 1,
                                old_core_faction: 0,
                            };
                            board.cell_development[idx2] = 2;
                        }
                        sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(82,1,'集計用',1)")
                            .execute(&st.pool).await.unwrap();
                        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,82,1)")
                            .execute(&st.pool).await.unwrap();
                        sqlx::query("UPDATE factions SET territory_count = 2, core_count = 2 WHERE id = 1")
                            .execute(&st.pool)
                            .await
                            .unwrap();
                        st.snapshot_version.fetch_add(1, Ordering::AcqRel);
                        st.invalidate_factions_cache();
                    }
                }
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_list, StatusCode::OK, "body={body_list}");
    assert_eq!(list_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(state.economy_reads.swap(0, Ordering::SeqCst), 1);
    let f1 = body_list
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == 1)
        .unwrap();
    assert_eq!(f1["ranking_alliance_id"], 82);
    assert_eq!(f1["territory_count"], 2);
    assert_eq!(f1["core_count"], 2);
    assert!(f1["settlement_income"].as_i64().unwrap() > body_det["settlement_income"].as_i64().unwrap());

    // 同じ更新後の詳細も公開一覧と同じ版の収支を返す。
    let (status, detail) = response_json(
        get_faction_detail_with_hook(Arc::clone(&state), logout_headers("tok_la"), 1, |_| async {})
            .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for key in ["points", "settlement_income", "settlement_upkeep", "settlement_tribute_delta", "settlement_net"] {
        assert_eq!(f1[key], detail[key], "{key}");
    }

    assert_eq!(state.economy_reads.swap(0, Ordering::SeqCst), 1);
    // 4) 公開一覧: 競合が継続する場合はキャッシュせず 503 を返す
    state.invalidate_factions_cache();
    let state_list_hook2 = Arc::clone(&state);
    let (st_list_503, _) = response_json(
        list_factions_with_hook(
            Arc::clone(&state),
            std::time::Duration::from_secs(60),
            move |_| {
                let st = Arc::clone(&state_list_hook2);
                async move {
                    st.invalidate_factions_cache();
                }
            },
        )
        .await,
    )
    .await;
    assert_eq!(st_list_503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.economy_reads.swap(0, Ordering::SeqCst), 0);
    assert!(state.read_factions_cache(1, std::time::Duration::from_secs(60)).is_err());
}

#[tokio::test]
async fn request_faction_points_replays_after_target_responds_and_does_not_collide_with_send() {
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.7:12360".parse().unwrap();

    // 1) op-req-1 で支払要求を作成
    let mut h_req1 = logout_headers("tok_la");
    h_req1.insert("x-idempotency-key", HeaderValue::from_static("op-req-1"));
    let (s1, b1) = response_json(
        request_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_req1.clone(),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "resp={b1}");
    let prop_id = b1["id"].as_i64().unwrap();
    let notifs_after_create: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント要求'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(notifs_after_create > 0);

    // 2) 相手勢力が要求を承認（point_transfer_proposals から削除される）
    let (sr, br) = response_json(
        respond_point_proposal(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_lb"),
            Path(prop_id),
            Json(PointProposalRespondPayload { accept: true }),
        )
        .await,
    )
    .await;
    assert_eq!(sr, StatusCode::OK, "resp={br}");

    let state = restart_points(state);
    // 3) 応答喪失後の元操作照会（check_only）と再送は、既存提案が消えていても新要求・通知を増やさない
    let mut h_check = h_req1.clone();
    h_check.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (sc, bc) = response_json(
        request_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_check,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(sc, StatusCode::OK, "resp={bc}");
    assert_eq!(bc["id"], prop_id);

    let active_props: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM point_transfer_proposals WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let notifs_after_check: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE title = 'ポイント要求'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(active_props, 0);
    assert_eq!(notifs_after_check, notifs_after_create);

    // 4) 明示的な別要求（新ID op-req-2）は従来どおり作成できる
    let mut h_req2 = logout_headers("tok_la");
    h_req2.insert("x-idempotency-key", HeaderValue::from_static("op-req-2"));
    let (s2, b2) = response_json(
        request_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_req2,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "resp={b2}");
    assert_ne!(b2["id"].as_i64().unwrap(), prop_id);

    // 5) 同じID文字列 op-req-1 でも op_kind が異なる直接送金（send）とは混同しない
    let (ss, bs) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_req1,
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 10,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss, StatusCode::OK, "resp={bs}");
    assert_eq!(bs["remaining_points"], 500);
}

#[tokio::test]
async fn transfer_faction_points_saturates_payee_and_rolls_back_on_credit_failure() {
    use super::super::points::{transfer_faction_points_in_tx, PointTransferBalanceMessages};
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.6:12349".parse().unwrap();

    // 受取側を i64::MAX - 10 にして送金 50 -> i64::MAX で飽和
    sqlx::query("UPDATE factions SET points = ? WHERE id = 2")
        .bind(i64::MAX - 10)
        .execute(&state.pool)
        .await
        .unwrap();
    let (status, body) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 50,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    let (a_pts, b_pts): (i64, i64) =
        sqlx::query_as("SELECT (SELECT points FROM factions WHERE id=1), (SELECT points FROM factions WHERE id=2)")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((a_pts, b_pts), (450, i64::MAX));

    // 加算側が失敗（受取勢力が滅亡済み）した場合、TX を破棄すると減算側もロールバックされる
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, is_extinct, created_at)
         VALUES (9, 1, 'Extinct', 9, 0, 1, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    {
        let mut tx = state.pool.begin().await.unwrap();
        let err = transfer_faction_points_in_tx(
            &mut tx,
            1,
            1,
            9,
            100,
            PointTransferBalanceMessages {
                debit_err_label: "減算失敗",
                credit_err_label: "加算失敗",
                credit_conflict_msg: "送金先の勢力状態が変化しました",
            },
        )
        .await
        .expect_err("滅亡勢力への加算は失敗するべき");
        let (err_status, err_body) = response_json(err).await;
        assert_eq!(err_status, StatusCode::CONFLICT);
        assert_eq!(err_body["error"], "送金先の勢力状態が変化しました");
        // drop(tx) でロールバック
    }
    let a_pts_after: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(a_pts_after, 450);
}

#[tokio::test]
async fn check_before_transfer_blocks_late_original() {
    for request in [false, true] {
        let (state, _, _, _, _) = setup_points_api_state().await;
        let call = |id: &'static str, check: bool| {
            let state = Arc::clone(&state);
            async move {
                let addr = ConnectInfo("127.0.0.9:12360".parse().unwrap());
                let mut headers = logout_headers("tok_la");
                headers.insert("x-idempotency-key", HeaderValue::from_static(id));
                if check {
                    headers.insert("x-point-op-check-only", HeaderValue::from_static("1"));
                }
                let body = Json(PointTransferPayload { target_faction_id: 2, amount: 10 });
                response_json(if request {
                    request_faction_points(addr, State(state), headers, body).await
                } else {
                    send_faction_points(addr, State(state), headers, body).await
                }).await
            }
        };
        let late = call("op-original", false);
        let (status, body) = call("op-original", true).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["cancelled"], true);
        assert_eq!(call("op-original", true).await.1, body);
        let result = call("op-replacement", false).await;
        assert_eq!(result.0, StatusCode::OK);
        assert_eq!(late.await.1["code"], "point_op_cancelled");
        assert_eq!(call("op-replacement", true).await, result);
        assert_eq!(call("op-replacement", false).await, result);
    }
}

#[tokio::test]
async fn distribute_reconfirms_changed_cooldown_before_spending_and_replays_original_terms() {
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr = "127.0.0.1:13260".parse().unwrap();
    {
        let mut rules = state.game_rules.write();
        rules.point_ap_distribution_cost = 100;
        rules.point_ap_distribution_ticks = 1;
        rules.point_ap_grant_cooldown_ticks = 0;
    }
    sqlx::query("UPDATE users SET ap = 0 WHERE faction_id=1").execute(&state.pool).await.unwrap();
    let payload = |ticks| DistributeFactionApPayload {
        expected_cost: Some(100),
        expected_refill_min: Some(state.current_ap_config().refill_min),
        expected_refill_max: Some(state.current_ap_config().refill_max),
        expected_distribution_ticks: Some(1),
        expected_member_count: Some(2),
        expected_cooldown_ticks: Some(ticks),
    };
    let mut h = logout_headers("tok_la");
    h.insert("x-idempotency-key", HeaderValue::from_static("dist-confirm-cooldown"));
    let old = payload(0);
    state.game_rules.write().point_ap_grant_cooldown_ticks = 1000;
    let stale = distribute_faction_ap_with_sampler(addr, state.clone(), h.clone(), 1, old,
        |_, _, _| panic!("再確認前に抽選しない")).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let read = || sqlx::query_as::<_,(i64,i64,i64,i64)>("SELECT points,ap_grant_cooldown_ticks,
        (SELECT SUM(ap) FROM users WHERE faction_id=1),
        (SELECT COUNT(*) FROM user_notifications WHERE title='APチャージ') FROM factions WHERE id=1");
    assert_eq!(read().fetch_one(&state.pool).await.unwrap(), (500,0,0,0));
    let (status, result) = response_json(distribute_faction_ap_with_sampler(
        addr, state.clone(), h.clone(), 1, payload(1000), |_, _, _| 10).await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read().fetch_one(&state.pool).await.unwrap(), (400,1000,10,2));
    state.game_rules.write().point_ap_grant_cooldown_ticks = 0;
    h.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let replay = response_json(distribute_faction_ap_with_sampler(
        addr, state.clone(), h, 1, payload(1000), |_, _, _| panic!("再抽選")).await).await;
    assert_eq!(replay, (StatusCode::OK, result));
    assert_eq!(read().fetch_one(&state.pool).await.unwrap(), (400,1000,10,2));
}

#[tokio::test]
async fn auto_ap_charge_respects_role_reserve_cooldown_and_full_ap() {
    let (state, leader, member, _, _) = setup_points_api_state().await;
    let save = |token, uid, reserve| set_auto_ap_charge(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()),
        confirmed_actor_headers(token, uid, 1), Path(1),
        Json(AutoApChargePayload {
            enabled: true, reserve, expected_version: Some("0".into()), expected_enabled: false, expected_reserve: 0,
            generation: state.persistent_board_generation.load(Ordering::Acquire).to_string(),
        }),
    );
    assert_eq!(save("tok_ma", member, 100).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(save("tok_la", leader, -1).await.status(), StatusCode::BAD_REQUEST);
    let mut events = state.broadcast_tx.subscribe();
    assert_eq!(save("tok_la", leader, 100).await.status(), StatusCode::OK);
    let frame = events.try_recv().unwrap();
    let setting: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(setting, serde_json::json!({"type":"auto_ap_settings_updated","faction_id":1}));
    assert_eq!(save("tok_la", leader, 0).await.status(), StatusCode::CONFLICT);
    {
        let mut rules = state.game_rules.write();
        rules.point_ap_distribution_cost = 400;
        rules.point_ap_distribution_ticks = 10;
        rules.point_ap_grant_cooldown_ticks = 3;
        rules.point_settlement_interval_ticks = 100;
        let mut cfg = state.ap_config.write();
        cfg.refill_min = 10;
        cfg.refill_max = 10;
        cfg.max_ap = 1000;
        cfg.endgame_ap_multiplier = 1.0;
    }
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    sqlx::query("UPDATE factions SET ever_had_territory=0, territory_count=0, core_count=0, points=499").execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap=0").execute(&state.pool).await.unwrap();
    let read = || sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT points, ap_grant_cooldown_ticks, (SELECT ap FROM users WHERE id=?) FROM factions WHERE id=1",
    ).bind(leader).fetch_one(&state.pool);
    state.execute_manual_tick().await.unwrap();
    assert_eq!(read().await.unwrap(), (499, 0, 10));
    sqlx::query("UPDATE factions SET points=500, ap_grant_cooldown_ticks=2 WHERE id=1").execute(&state.pool).await.unwrap();
    state.execute_manual_tick().await.unwrap();
    assert_eq!(read().await.unwrap(), (500, 1, 20));
    let mut events = state.broadcast_tx.subscribe();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let conn = state.register_ws_user_sender(leader, "tok_la".to_string(), tx);
    state.execute_manual_tick().await.unwrap();
    assert_eq!(read().await.unwrap(), (100, 3, 80));
    let mut scoped = false;
    let mut tick = false;
    while let Ok(frame) = events.try_recv() {
        if frame.first() != Some(&OP_SERVER_EVENT_JSON) { continue; }
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        if ev["type"] == "hourly_tick" {
            assert_eq!(ev["auto_ap_charge_only"], true);
            tick = true;
        }
        if ev["type"] == "faction_points_updated" {
            assert_eq!(ev["affected_faction_ids"], serde_json::json!([1]));
            scoped = true;
        }
    }
    assert!(tick && scoped);
    let mut history = false;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() != Some(&OP_SERVER_EVENT_JSON) { continue; }
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        if ev["type"] == "point_request_notice" {
            assert_eq!(ev["history_only"], true);
            history = true;
        }
    }
    assert!(history);
    state.unregister_ws_user_sender(leader, conn);
    sqlx::query("UPDATE factions SET points=500, ap_grant_cooldown_ticks=0 WHERE id=1").execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap=1000").execute(&state.pool).await.unwrap();
    state.execute_manual_tick().await.unwrap();
    assert_eq!(read().await.unwrap(), (500, 0, 1000));
}

#[tokio::test]
async fn auto_ap_charge_rejects_delayed_enable_after_round_trip() {
    let (state, leader, vice, _, _) = setup_points_api_state().await;
    sqlx::query("UPDATE faction_members SET is_vice_leader=1 WHERE user_id=?")
        .bind(vice).execute(&state.pool).await.unwrap();
    let save = |token, uid, enabled, reserve, expected_enabled, expected_reserve, version: i64| {
        set_auto_ap_charge(
            ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()),
            confirmed_actor_headers(token, uid, 1), Path(1),
            Json(AutoApChargePayload {
                enabled, reserve, expected_enabled, expected_reserve,
                expected_version: Some(version.to_string()),
                generation: state.persistent_board_generation.load(Ordering::Acquire).to_string(),
            }),
        )
    };
    // Aの要求を構築だけしておき、Bの2回の保存が確定した後に初めて処理する。
    let delayed = save("tok_la", leader, true, 0, false, 0, 0);
    assert_eq!(save("tok_ma", vice, false, 0, false, 0, 0).await.status(), StatusCode::OK);
    assert_eq!(save("tok_ma", vice, true, 500, false, 0, 0).await.status(), StatusCode::OK);
    assert_eq!(save("tok_ma", vice, false, 0, true, 500, 1).await.status(), StatusCode::OK);
    assert_eq!(delayed.await.status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE factions SET ever_had_territory=0, territory_count=0, core_count=0, points=500")
        .execute(&state.pool).await.unwrap();
    state.game_rules.write().point_ap_distribution_cost = 400;
    state.game_rules.write().point_settlement_interval_ticks = 100;
    state.ap_config.write().refill_min = 10;
    state.ap_config.write().refill_max = 10;
    state.ap_config.write().endgame_ap_multiplier = 1.0;
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();
    // 通常補充の10APだけが増える。
    let row: (bool,i64,i64,i64,i64,i64,i64) = sqlx::query_as(
        "SELECT auto_ap_charge,auto_ap_version,points,ap_grant_cooldown_ticks,
         (SELECT ap FROM users WHERE id=?),
         (SELECT count(*) FROM player_logs WHERE summary LIKE '%APチャージ%'),
         (SELECT count(*) FROM user_notifications WHERE title='APチャージ') FROM factions WHERE id=1",
    ).bind(leader).fetch_one(&state.pool).await.unwrap();
    assert_eq!(row, (false,2,500,0,60,0,0));
}

#[tokio::test]
async fn auto_ap_charge_is_spent_by_auto_paint_in_same_tick() {
    let (state, leader, member, _, _) = setup_points_api_state().await;
    {
        let mut board = state.board.write();
        let idx = board.idx(25, 25);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        let idx2 = board.idx(0, 0);
        board.cells[idx2].faction_id = 2;
        board.cells[idx2].color_id = 2;
        board.cells[idx2].layers = 1;
        board.cells[idx2].set_core(true);
    }
    {
        let mut rules = state.game_rules.write();
        rules.point_ap_distribution_cost = 400;
        rules.point_ap_distribution_ticks = 10;
        rules.point_ap_grant_cooldown_ticks = 3;
        rules.point_settlement_interval_ticks = 100;
        let mut cfg = state.ap_config.write();
        cfg.refill_min = 10;
        cfg.refill_max = 10;
        cfg.max_ap = 1000;
        cfg.endgame_ap_multiplier = 1.0;
    }
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    sqlx::query("UPDATE factions SET auto_ap_charge=1, auto_ap_reserve=100, points=500, ap_grant_cooldown_ticks=1, territory_count=1, core_count=1, allow_auto_paint=1 WHERE id=1")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET territory_count=1, core_count=1 WHERE id=2")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap=0, auto_paint_enabled=1, auto_paint_reserve_ap=0 WHERE id=?")
        .bind(leader).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap=0, auto_paint_enabled=0 WHERE id=?")
        .bind(member).execute(&state.pool).await.unwrap();

    let mut events = state.broadcast_tx.subscribe();
    state.execute_manual_tick().await.unwrap();

    // 通常補充10AP + チャージ配布50AP = 60AP。自動塗りOnのleaderは同一Tickで60APを使い切る。
    let row: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks,
         (SELECT ap FROM users WHERE id=?),
         (SELECT ap FROM users WHERE id=?)
         FROM factions WHERE id=1",
    )
    .bind(leader)
    .bind(member)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(row.0, 100, "費用400ptが減算される");
    assert_eq!(row.1, 3, "発動Tickで待機が減算されず規定値3で記録される");
    assert!(row.2 < 50, "自動塗りOnのleaderはチャージ分も同一Tickで消費する: leader_ap={}", row.2);
    assert_eq!(row.3, 60, "自動塗りOffのmemberは通常補充+チャージ分の60APを保持する");

    let owned_cells = state.board.read().cells.iter().filter(|c| c.faction_id == 1).count();
    assert!(owned_cells > 11, "通常補充10AP分を超えて同一Tickで塗れる: owned_cells={owned_cells}");

    let mut charge_only = false;
    let mut scoped_points = false;
    while let Ok(frame) = events.try_recv() {
        if frame.first() != Some(&OP_SERVER_EVENT_JSON) { continue; }
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        if ev["type"] == "hourly_tick" {
            charge_only = ev["auto_ap_charge_only"] == true;
        }
        if ev["type"] == "faction_points_updated" {
            scoped_points = ev["affected_faction_ids"] == serde_json::json!([1]);
        }
    }
    assert!(charge_only && scoped_points, "費用以外の残高変動がないTickは限定通知のまま");
}

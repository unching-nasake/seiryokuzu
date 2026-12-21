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
async fn refill_faction_all_ap_validates_role_cost_cooldown_idempotency_and_clamps_ap() {
    let (state, uid_leader_a, uid_member_a, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // AP 上限を 100 として、1人は 25（100へ満杯）、1人は 120（上限超過は削らない）に設定
    let mut ap_cfg = state.current_ap_config();
    ap_cfg.max_ap = 100;
    *state.ap_config.write() = ap_cfg;
    let mut rules = state.current_game_rules();
    rules.point_ap_refill_all_cost = 100_000;
    rules.point_ap_grant_cooldown_ticks = 10;
    *state.game_rules.write() = rules;

    sqlx::query("UPDATE users SET ap = 25 WHERE id = ?")
        .bind(uid_leader_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 120 WHERE id = ?")
        .bind(uid_member_a)
        .execute(&state.pool)
        .await
        .unwrap();

    // 一般メンバーは 403
    let (status, _) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ma"),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 確認額が現在設定と不一致なら 409 point_refill_cost_changed
    let (status, body) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_la"),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(50_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "point_refill_cost_changed");
    assert_eq!(body["cost"], 100_000);

    // 残高不足 (500 < 100_000) は 409
    let (status, _) = response_json(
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
    assert_eq!(status, StatusCode::CONFLICT);

    // 残高を 100K ちょうどにし、WS 購読して正常実行を確認
    sqlx::query("UPDATE factions SET points = 100000 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let (user_tx, mut user_rx) = tokio::sync::mpsc::channel(16);
    let conn_id = state.register_ws_user_sender(uid_leader_a, "tok_la".to_string(), user_tx);

    let mut h_op = logout_headers("tok_la");
    h_op.insert("x-idempotency-key", HeaderValue::from_static("op-refill-1"));
    let (status, body) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_op.clone(),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["spent_points"], 100_000);
    assert_eq!(body["remaining_points"], 0);
    assert_eq!(body["effective_max_ap"], 100);
    assert_eq!(body["cooldown_ticks"], 10);

    let (pts, cd): (i64, i64) =
        sqlx::query_as("SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((pts, cd), (0, 10));

    let leader_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid_leader_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let member_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(uid_member_a)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(leader_ap, 100);
    assert_eq!(member_ap, 120);

    // ap_synced（版付き）が配信されたこと
    let mut saw_ap_sync = false;
    while let Ok(frame) = user_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "ap_synced" {
                assert_eq!(ev["ap"], 100);
                assert!(ev["ap_version"].as_u64().unwrap_or(0) > 0);
                saw_ap_sync = true;
            }
        }
    }
    state.unregister_ws_user_sender(uid_leader_a, conn_id);
    assert!(saw_ap_sync);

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

    // 同一操作IDリプレイは前回結果を返す
    let (s_rep, b_rep) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_op,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(s_rep, StatusCode::OK);
    assert_eq!(b_rep, body);

    // クールダウン中の再実行は 409（副主昇格後も拒否）
    sqlx::query("UPDATE factions SET points = 200000 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = 1 AND user_id = ?")
        .bind(uid_member_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let (status, _) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ma"),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: None }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // クールダウン解除後は副主でも成功
    sqlx::query("UPDATE factions SET ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 0 WHERE id = ?")
        .bind(uid_leader_a)
        .execute(&state.pool)
        .await
        .unwrap();
    let (status, _) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            logout_headers("tok_ma"),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn refill_faction_all_ap_replays_saved_result_after_price_change_and_rejects_new_op() {
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();
    sqlx::query("UPDATE factions SET points = 250000, ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    let mut h_old_op = logout_headers("tok_la");
    h_old_op.insert("x-idempotency-key", HeaderValue::from_static("op-refill-price-change-1"));

    // 1. 価格 100,000 で確定
    let (st1, body1) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_old_op.clone(),
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "body1={body1}");

    let pts_after_first: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts_after_first, 150_000);
    let logs_after_first: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = 1 AND summary LIKE '%全メンバー%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs_after_first, 1);

    // 2. 応答喪失後に価格が 150,000 へ改定され、クールダウンも 0 になった状態を作る
    state.game_rules.write().point_ap_refill_all_cost = 150_000;
    sqlx::query("UPDATE factions SET ap_grant_cooldown_ticks = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    // 3. 旧操作ID＋旧確認額 (100,000) で再送すると保存済み成功を返し、引落し・ログは 1 回のまま
    let (st_replay, body_replay) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_old_op,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_replay, StatusCode::OK);
    assert_eq!(body_replay, body1);
    let pts_after_replay: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts_after_replay, 150_000);
    let logs_after_replay: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = 1 AND summary LIKE '%全メンバー%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs_after_replay, 1);

    // 4. 未処理の新操作ID＋旧確認額 (100,000) は 409 で拒否し、残高・ログとも変更なし
    let mut h_new_op = logout_headers("tok_la");
    h_new_op.insert("x-idempotency-key", HeaderValue::from_static("op-refill-price-change-2"));
    let (st_new, body_new) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_new_op,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_new, StatusCode::CONFLICT);
    assert_eq!(body_new["code"], "point_refill_cost_changed");
    let pts_after_new: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts_after_new, 150_000);
    let logs_after_new: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND faction_id = 1 AND summary LIKE '%全メンバー%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs_after_new, 1);

    // 5. check-only 照合: 未処理IDは価格一致・残高十分・CD0でも新規実行せず 404 point_op_not_found を返す
    state.game_rules.write().point_ap_refill_all_cost = 100_000;
    let mut h_check_miss = logout_headers("tok_la");
    h_check_miss.insert("x-idempotency-key", HeaderValue::from_static("op-refill-never-sent"));
    h_check_miss.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_miss, body_miss) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_check_miss,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_miss, StatusCode::NOT_FOUND, "body_miss={body_miss}");
    assert_eq!(body_miss["code"], "point_op_not_found");
    let pts_after_miss: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts_after_miss, 150_000);

    // 6. check-only 照合: 確定済みIDは残高0・CD中でも保存済み成功を返す
    sqlx::query("UPDATE factions SET points = 0, ap_grant_cooldown_ticks = 9 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let mut h_check_hit = logout_headers("tok_la");
    h_check_hit.insert("x-idempotency-key", HeaderValue::from_static("op-refill-price-change-1"));
    h_check_hit.insert("x-point-op-check-only", HeaderValue::from_static("1"));
    let (st_hit, body_hit) = response_json(
        refill_faction_all_ap(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_check_hit,
            Path(1),
            Json(RefillFactionAllApPayload { expected_cost: Some(100_000) }),
        )
        .await,
    )
    .await;
    assert_eq!(st_hit, StatusCode::OK);
    assert_eq!(body_hit, body1);
}

#[tokio::test]
async fn send_request_respond_cancel_and_diplomacy_point_proposals() {
    let (state, _, _, _, _) = setup_points_api_state().await;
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

    // 残高不足は 409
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
    assert_eq!(body["remaining_points"], 450);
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

    // 残高を充足させると承認成功＆送金＆提案削除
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
    assert_eq!((a_pts, b_pts), (200, 1060));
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
    let cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM point_transfer_proposals")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(cnt2, 0);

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
                target_faction_id: 2,
                terms: vec![CeasefireTermInput::PointTransfer {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    amount: 50,
                }],
                counter_proposal_id: None,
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

#[tokio::test]
async fn send_is_idempotent_per_operation_id() {
    let (state, _, _, _, _) = setup_points_api_state().await;
    let addr: SocketAddr = "127.0.0.5:12348".parse().unwrap();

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
                amount: 30,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss1, StatusCode::OK);
    assert_eq!(sb1["remaining_points"], 470);

    let (ss2, sb2) = response_json(
        send_faction_points(
            ConnectInfo(addr),
            State(Arc::clone(&state)),
            h_send1.clone(),
            Json(PointTransferPayload {
                target_faction_id: 2,
                amount: 30,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss2, StatusCode::OK);
    assert_eq!(sb2, sb1);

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
                amount: 30,
            }),
        )
        .await,
    )
    .await;
    assert_eq!(ss3, StatusCode::OK);
    assert_eq!(sb3["remaining_points"], 440);
}

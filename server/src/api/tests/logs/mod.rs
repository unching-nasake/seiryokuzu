use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod events_rankings_and_visibility;
mod player_logs_and_filters;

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

use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod lifecycle_and_notifications;
mod membership_and_roles;
mod settings_and_permissions;

async fn faction_actor_fixture() -> (Arc<AppState>, SocketAddr, HeaderMap, HeaderMap) {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let mut sessions = Vec::new();
    for name in ["leader", "applicant", "member", "visitor", "other"] {
        let session = rand::random::<u64>().to_string();
        insert_test_user(&state.pool, name, &session).await;
        sessions.push(session);
    }
    for sql in [
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, join_policy, created_at)
         VALUES (1, 'A', 1, 1, 1, '2026'), (1, 'B', 2, 5, 0, '2026')",
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, '2026'), (1, 3, '2026'), (2, 5, '2026')",
        "UPDATE users SET faction_id = 1 WHERE id IN (1, 3)",
        "UPDATE users SET faction_id = 2 WHERE id = 5",
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (1, 2, '2026')",
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')",
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
         VALUES (1, 1, 2, 1, '2026', 20, 30), (1, 2, 1, 5, '2026', 20, 30)",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    // 操作権限のあるセッションに切り替わったが、画面には切替前の確認情報が残っている。
    let stale = |uid: usize, fid: i64| {
        let mut headers = auth_headers(&sessions[uid - 1]);
        headers.insert("x-logout-id", auth_api::logout_id(&sessions[2]).parse().unwrap());
        headers.insert("x-expected-user-id", uid.to_string().parse().unwrap());
        headers.insert("x-expected-faction-id", fid.to_string().parse().unwrap());
        headers
    };
    (
        state,
        "127.0.0.1:12345".parse().unwrap(),
        stale(1, 1),
        stale(4, 0),
    )
}

async fn assert_actor_changed(request: impl std::future::Future<Output = Response>) {
    let response = request.await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], "actor_changed");
}

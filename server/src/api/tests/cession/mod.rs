use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod annexation;
mod cooldown_and_notifications;
mod partial;
mod requests_and_limits;

async fn setup_annexation() -> (Arc<AppState>, SocketAddr, i64, i64, i64, i64) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let a_lead = insert_test_user(&state.pool, "anx_a_lead", "tok_anx_al").await;
    let a_vice = insert_test_user(&state.pool, "anx_a_vice", "tok_anx_av").await;
    let _b_lead = insert_test_user(&state.pool, "anx_b_lead", "tok_anx_bl").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_al"),
            Json(CreateFactionPayload { name: "AnnexA".into(), color_id: 5, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_bl"),
            Json(CreateFactionPayload { name: "AnnexB".into(), color_id: 25, x: Some(11), y: Some(10), expected_ap_cost: None }),
        ).await.status(), StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AnnexA'").fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'AnnexB'").fetch_one(&state.pool).await.unwrap();

    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_anx_av"), Path(fid_a)).await.status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE faction_members SET is_vice_leader = 1 WHERE faction_id = ? AND user_id = ?")
        .bind(fid_a).bind(a_vice).execute(&state.pool).await.unwrap();
    (state, addr, fid_a, fid_b, a_lead, a_vice)
}

async fn insert_cession_session(state: &AppState, token: &str, uid: i64, exp: i64) {
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)")
        .bind(hash_session_token(token)).bind(uid).bind(crate::db::now_rfc3339()).bind(exp)
        .execute(&state.pool).await.unwrap();
}

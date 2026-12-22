use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

mod alliance;
mod ceasefire;
mod get_diplomacy;
mod phase_and_misc;
mod protectorate;
mod secession;

async fn advance_ceasefires(state: &AppState, ticks: i64) -> Vec<crate::db::ceasefires::Notice> {
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("UPDATE membership_clock SET ticks=ticks+?").bind(ticks).execute(&mut *tx).await.unwrap();
    let notices = crate::db::ceasefires::advance(&mut tx, 1, state.current_game_rules()).await.unwrap();
    tx.commit().await.unwrap();
    state.invalidate_diplomacy_cache();
    notices
}

async fn two_leaders() -> (Arc<AppState>, SocketAddr) {
    let state = Arc::new(AppState::new(test_config(),init_memory_db().await.unwrap(),
        Board::from_terrain(100,100,&vec![1;10000]),MapGenParams::default_with_seed(1),1));
    *state.phase_override.write()=Some(SeasonPhase::Active);
    let addr="127.0.0.1:12345".parse().unwrap();
    for (i,token) in [(1,"tok_x"),(2,"tok_y")] {
        insert_test_user(&state.pool,token,token).await;
        assert!(create_faction(ConnectInfo(addr),State(state.clone()),auth_headers(token),
            Json(CreateFactionPayload{name:token.into(),color_id:i,x:Some(1),y:Some(i),expected_ap_cost:None})).await.status().is_success());
    }
    (state, addr)
}

async fn alliance_fixture() -> (Arc<AppState>, SocketAddr, String) {
    let (state, addr) = two_leaders().await;
    insert_test_user(&state.pool, "tok_z", "tok_z").await;
    let response = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_z"),
        Json(CreateFactionPayload { name: "tok_z".into(), color_id: 3, x: Some(1), y: Some(3), expected_ap_cost: None }),
    ).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'同盟',1)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1)")
        .execute(&state.pool).await.unwrap();
    let generation = state.current_entity_generation().await.unwrap();
    (state, addr, generation)
}

fn alliance_op(state: &Arc<AppState>, addr: SocketAddr, generation: &str, token: &str, action: AllianceAction)
    -> impl std::future::Future<Output = Response> + 'static
{
    // 別の利用者の操作を同一IPの連打として扱わない。
    let addr = match token {
        "tok_y" => "127.0.0.2:12345".parse().unwrap(),
        "tok_z" => "127.0.0.3:12345".parse().unwrap(),
        _ => addr,
    };
    let mut headers = auth_headers(token);
    headers.insert("x-alliance-generation", generation.parse().unwrap());
    change_alliance(ConnectInfo(addr), State(state.clone()), headers, Json(action))
}

async fn pending_alliance_count(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM alliance_requests").fetch_one(&state.pool).await.unwrap()
}

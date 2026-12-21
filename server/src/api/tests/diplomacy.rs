use super::super::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;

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

#[tokio::test]
async fn stale_campaign_and_ceasefire_actor_is_rejected_before_mutation() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    for (user, fid, session) in [(2, 1, "tok_x"), (1, 2, "tok_x"), (1, 1, "tok_y")] {
        let mut h = auth_headers("tok_x");
        h.insert("x-logout-id", hash_session_token(&format!("logout:{session}")).parse().unwrap());
        h.insert("x-expected-user-id", user.to_string().parse().unwrap());
        h.insert("x-expected-faction-id", fid.to_string().parse().unwrap());
        let response = change_campaign(ConnectInfo(addr), State(state.clone()), h.clone(),
            Path(1), Json(WarAction::Join { expected_immediate: None, expected_waiting: None })).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = propose_ceasefire(ConnectInfo(addr), State(state.clone()), h,
            Json(CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None })).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn ceasefire_expiry_cooldown_and_late_acceptance() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let propose = || propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Json(CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }));
    let accept = |id| respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
        Path(id), Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }));
    assert_eq!(propose().await.status(), StatusCode::OK);
    let expired = advance_ceasefires(&state, 20).await;
    assert_eq!(expired[0].expired_offer, Some((1, 2)));
    assert_eq!(accept(1).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_expiry_cooldown_ticks = 2;
    advance_ceasefires(&state, 20).await;
    assert_eq!(propose().await.status(), StatusCode::TOO_MANY_REQUESTS);
    advance_ceasefires(&state, 2).await;
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_grace_ticks = 0;
    advance_ceasefires(&state, 19).await;
    assert_eq!(accept(3).await.status(), StatusCode::OK);
    assert_eq!(propose().await.status(), StatusCode::CONFLICT);
    let scheduled: i64 = sqlx::query_scalar("SELECT effective_tick-ticks FROM ceasefire_schedules CROSS JOIN membership_clock")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(scheduled, 11);
    let active = advance_ceasefires(&state, 11).await;
    assert_eq!(active[0].expired_offer, None);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT remaining_ticks FROM diplomacy_truces")
        .fetch_one(&state.pool).await.unwrap(),20);
}

#[tokio::test]
async fn caller_alliance_data_tracks_invites_and_membership_without_cache_delay() {
    let (state, addr) = two_leaders().await;
    insert_test_user(&state.pool, "tok_z", "tok_z").await;
    let created = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_z"),
        Json(CreateFactionPayload { name: "tok_z".into(), color_id: 3, x: Some(1), y: Some(3), expected_ap_cost: None }),
    ).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let pool = &state.pool;
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES(1,1,'同盟',1)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id) VALUES(1,1,1),(1,1,3)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_invites(season_id, alliance_id, faction_id) VALUES(1,1,2)")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_cooldowns(season_id, faction_id, remaining_ticks) VALUES(1,2,3)")
        .execute(pool).await.unwrap();
    let read = |uid| crate::api::alliances::caller_alliance_data(pool, 1, uid);
    let (fid, remaining, sent) = read(1).await.unwrap();
    assert_eq!((fid, remaining, sent.len()), (1, 0, 1));
    assert_eq!(read(3).await.unwrap().2, sent);
    assert_eq!(read(2).await.unwrap(), (2, 3, sent));
    sqlx::query("DELETE FROM alliance_members WHERE faction_id = 1").execute(pool).await.unwrap();
    assert!(read(1).await.unwrap().2.is_empty());
    assert_eq!(read(2).await.unwrap().2.len(), 1);
    assert_eq!(read(999).await.unwrap(), (0, 0, Vec::new()));
}
#[tokio::test]
async fn alliance_and_campaign_require_faction_management_role() {
    let (state, addr) = two_leaders().await;
    let uid = insert_test_user(&state.pool, "candidate", "tok_candidate").await;
    let alliance = || change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_candidate"),
        Json(AllianceAction::Create { name: "同盟".into(), color_id: 1 }),
    );
    let campaign = |war| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_candidate"),
        Path(war), Json(WarAction::Propose),
    );
    assert_eq!(alliance().await.status(), StatusCode::FORBIDDEN);
    assert_eq!(campaign(1).await.status(), StatusCode::FORBIDDEN);

    sqlx::query("UPDATE users SET faction_id=1 WHERE id=?")
        .bind(uid).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(1,?,0,?)")
        .bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
    assert_eq!(alliance().await.status(), StatusCode::FORBIDDEN);
    assert_eq!(campaign(1).await.status(), StatusCode::FORBIDDEN);

    sqlx::query("UPDATE faction_members SET is_vice_leader=1 WHERE user_id=?")
        .bind(uid).execute(&state.pool).await.unwrap();
    assert_eq!(alliance().await.status(), StatusCode::OK);
    let war = {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap()
    };
    assert_eq!(campaign(war).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn campaign_rejection_limits_only_sender_and_allows_reverse_offer() {
    let (state, addr) = two_leaders().await;
    let created = change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Json(AllianceAction::Create { name: "同盟".into(), color_id: 1 }),
    ).await;
    assert_eq!(created.status(), StatusCode::OK);
    let war = {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap()
    };
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    use WarAction::*;
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: false }).await.status(), StatusCode::OK);
    let offers: i64 = sqlx::query_scalar("SELECT count(*) FROM war_offers")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(offers, 0);
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(run("tok_y", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Cancel { offer_id: 2 }).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn invited_ally_can_join_and_representatives_can_end_joint_war() {
    let (state, addr) = two_leaders().await;
    insert_test_user(&state.pool, "tok_z", "tok_z").await;
    let resp = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_z"),
        Json(CreateFactionPayload { name: "tok_z".into(), color_id: 3, x: Some(1), y: Some(3), expected_ap_cost: None }),
    ).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let war = {
        let mut db = state.pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'同盟',1)")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,3)")
            .execute(&mut *db).await.unwrap();
        crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap()
    };
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    use WarAction::*;
    assert_eq!(run("tok_z", Join { expected_immediate: None, expected_waiting: None }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_z", Propose).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true }).await.status(), StatusCode::OK);
    assert_eq!(crate::db::wars::list(&state.pool,1).await.unwrap()[0]["effective_in"],30);
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::CONFLICT);
    advance_ceasefires(&state, 30).await;
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM diplomacy_wars WHERE war_id=?")
        .bind(war).fetch_one(&state.pool).await.unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn alliance_independent_updates_preserve_other_fields_and_reject_stale_edits() {
    use AllianceAction::*;
    let (state, addr) = two_leaders().await;
    let run = |action| change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"), Json(action),
    );
    assert_eq!(run(Create { name: "旧名".into(), color_id: 1 }).await.status(), StatusCode::OK);
    let rename = || Update { alliance_id: 1, name: Some("新名".into()), expected_name: Some("旧名".into()),
        color_id: None, expected_color_id: None };
    let recolor = || Update { alliance_id: 1, name: None, expected_name: None,
        color_id: Some(2), expected_color_id: Some(1) };
    assert_eq!(run(rename()).await.status(), StatusCode::OK);
    assert_eq!(run(recolor()).await.status(), StatusCode::OK);
    assert_eq!(run(rename()).await.status(), StatusCode::CONFLICT);
    assert_eq!(run(recolor()).await.status(), StatusCode::CONFLICT);
    let result: (String, i64) = sqlx::query_as("SELECT name,color_id FROM alliances WHERE id=1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(result, ("新名".into(), 2));
}

#[tokio::test]
async fn alliance_decline_and_cancel_log_both_parties() {
    use AllianceAction::*;
    let (state, addr) = two_leaders().await;
    let run = |token: &str, action| change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Json(action),
    );
    assert_eq!(run("tok_x", Create { name: "同盟".into(), color_id: 1 }).await.status(), StatusCode::OK);
    let epoch = || state.diplomacy_cache_epoch.load(std::sync::atomic::Ordering::Acquire);
    let before = epoch();
    for (actor, action, expected) in [
        ("tok_y", Respond { invite_id: 1, accept: false }, (2, 1)),
        ("tok_x", Cancel { invite_id: 2 }, (1, 2)),
    ] {
        assert_eq!(run("tok_x", Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
        assert_eq!(run(actor, action).await.status(), StatusCode::OK);
        let row: (i64, i64) = sqlx::query_as(
            "SELECT faction_id, target_faction_id FROM player_logs WHERE category='diplomacy' AND visibility=? ORDER BY id DESC LIMIT 1",
        ).bind(LOG_VISIBILITY_DIPLOMACY_PARTIES).fetch_one(&state.pool).await.unwrap();
        assert_eq!(row, expected);
        assert_eq!(epoch(), before);
    }
}

#[tokio::test]
async fn alliance_management_preserves_seats_and_checks_capacity() {
    let (state, addr) = two_leaders().await;
    let run = |token: &str, action| change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Json(action),
    );
    use AllianceAction::*;
    assert!(run("tok_x", Create { name: "同盟".into(), color_id: 1 }).await.status().is_success());
    assert!(run("tok_x", Invite { alliance_id: 1, faction_id: 2 }).await.status().is_success());
    state.game_rules.write().alliance_max_members = 1;
    assert_eq!(run("tok_y", Respond { invite_id: 1, accept: true }).await.status(), StatusCode::CONFLICT);
    state.game_rules.write().alliance_max_members = 2;
    assert!(run("tok_y", Respond { invite_id: 1, accept: true }).await.status().is_success());
    assert!(run("tok_x", Transfer { alliance_id: 1, faction_id: 2 }).await.status().is_success());
    assert_eq!(run("tok_x", Update { alliance_id: 1, name: Some("旧".into()), color_id: Some(3), expected_name: None, expected_color_id: None }).await.status(), StatusCode::FORBIDDEN);
    assert!(run("tok_y", Update { alliance_id: 1, name: Some("新".into()), color_id: Some(4), expected_name: None, expected_color_id: None }).await.status().is_success());
    let list = alliances::list(&state.pool, 1).await.unwrap();
    assert_eq!(list[0], serde_json::json!({"id":1,"name":"新","color_id":4,"members":[2,1]}));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT id FROM alliance_members WHERE faction_id=2")
        .fetch_one(&state.pool).await.unwrap(), 2);
}

#[tokio::test]
async fn voluntary_leave_blocks_immediate_alliance_creation() {
    let (state, addr) = two_leaders().await;
    let run = |token: &str, action| change_alliance(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Json(action),
    );
    use AllianceAction::*;
    assert!(run("tok_y", Create { name: "同盟".into(), color_id: 1 }).await.status().is_success());
    state.game_rules.write().alliance_rejoin_cooldown_ticks = 2;
    assert!(run("tok_y", Leave { alliance_id: 1 }).await.status().is_success());
    assert!(run("tok_x", Create { name: "解散用".into(), color_id: 2 }).await.status().is_success());
    assert!(run("tok_x", Disband { alliance_id: 2 }).await.status().is_success());
    assert_eq!(run("tok_x", Create { name: "待機".into(), color_id: 5 }).await.status(), StatusCode::CONFLICT);
    assert_eq!(run("tok_y", Create { name: "待機".into(), color_id: 5 }).await.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn alliance_invitation_checks_enemies_and_transfers_leadership() {
    let (state, addr) = two_leaders().await;
    let run=|token:&str,action|change_alliance(ConnectInfo(addr),State(state.clone()),auth_headers(token),Json(action));
    use AllianceAction::*;
    assert!(run("tok_x",Create{name:"同盟".into(),color_id:1}).await.status().is_success());
    assert!(run("tok_x",Invite{alliance_id:1,faction_id:2}).await.status().is_success());
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')").execute(&state.pool).await.unwrap();
    assert_eq!(run("tok_y",Respond{invite_id:1,accept:true}).await.status(),StatusCode::CONFLICT);
    sqlx::query("DELETE FROM diplomacy_wars").execute(&state.pool).await.unwrap();
    assert!(run("tok_y",Respond{invite_id:1,accept:true}).await.status().is_success());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM user_notifications WHERE title='同盟招待' AND user_id=2")
        .fetch_one(&state.pool).await.unwrap(), 1);
    assert_eq!(run("tok_y",Disband{alliance_id:1}).await.status(),StatusCode::FORBIDDEN);
    assert!(run("tok_x",Leave{alliance_id:1}).await.status().is_success());
    assert!(run("tok_y",Disband{alliance_id:1}).await.status().is_success());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM user_notifications WHERE title IN ('盟主交代','同盟解散') AND user_id=2")
        .fetch_one(&state.pool).await.unwrap(), 2);
    assert!(alliances::list(&state.pool,1).await.unwrap().is_empty());
}

#[tokio::test]
async fn respond_ceasefire_records_diplomacy_log_and_get_diplomacy_returns_500_on_db_error() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u1 = insert_test_user(&state.pool, "cf_u1", "tok_cf1").await;
    let _u2 = insert_test_user(&state.pool, "cf_u2", "tok_cf2").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(CreateFactionPayload { name: "CF1".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Json(CreateFactionPayload { name: "CF2".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CF1'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'CF2'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = war_pair(fid1 as u16, fid2 as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf1"),
            Json(CeasefireProposePayload {
                target_faction_id: fid2,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
        .bind(fid1)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1")
        .execute(&state.pool).await.unwrap();
    let stale = respond_ceasefire(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_cf2"), Path(prop_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    ).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa).bind(fb).bind(&now).execute(&state.pool).await.unwrap();

    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf2"),
            Path(prop_id),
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

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'diplomacy' AND faction_id = ?",
    )
    .bind(fid2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1, "停戦応答も diplomacy ログへ記録されるべきです");

    state.pool.close().await;
    let dip_err = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(dip_err.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn ceasefire_events_notify_parties_with_names() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_a = insert_test_user(&state.pool, "u_cf_a", "tok_cf_a").await;
    let u_b = insert_test_user(&state.pool, "u_cf_b", "tok_cf_b").await;
    let u_c = insert_test_user(&state.pool, "u_cf_c", "tok_cf_c").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    for (tok, name, cid) in [
        ("tok_cf_a", "停戦国A", 1),
        ("tok_cf_b", "停戦国B", 2),
        ("tok_cf_c", "第三国C", 3),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload { name: name.into(), color_id: cid, x: Some(99), y: Some(cid), expected_ap_cost: None }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let (fa, fb) = war_pair(fid_a as u16, fid_b as u16);
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(Utc::now().to_rfc3339())
    .execute(&state.pool)
    .await
    .unwrap();

    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(16);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::channel(16);
    let (tx_c, mut rx_c) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(u_a, "tok_cf_a".to_string(), tx_a);
    state.register_ws_user_sender(u_b, "tok_cf_b".to_string(), tx_b);
    state.register_ws_user_sender(u_c, "tok_cf_c".to_string(), tx_c);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // 1) 停戦提案 -> 当事者 A, B にのみ送信され、第三者 C および全体ブロードキャストには流れない
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_a"),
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
    for rx in [&mut rx_a, &mut rx_b] {
        let f = rx.try_recv().expect("当事者に停戦提案通知が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "ceasefire_proposed");
        assert_eq!(ev["from_faction_name"], "停戦国A");
        assert_eq!(ev["to_faction_name"], "停戦国B");
        assert_eq!(ev["actor_user_id"], u_a);
    }
    assert!(rx_c.try_recv().is_err(), "第三者には停戦提案通知が届かない");
    let f_pub_prop = bcast_rx
        .try_recv()
        .expect("停戦提案時は公開ログ更新シグナルのみ全体ブロードキャストされるべきです");
    let ev_pub_prop: serde_json::Value = serde_json::from_slice(&f_pub_prop[1..]).unwrap();
    assert_eq!(ev_pub_prop["type"], "public_log_updated");
    assert!(bcast_rx.try_recv().is_err(), "ceasefire_proposed は全体ブロードキャストされない");

    let prop_id: i64 =
        sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
            .bind(fid_a)
            .fetch_one(&state.pool)
            .await
            .unwrap();

    // 2) 停戦却下 -> 当事者 A, B にのみ送信され、第三者 C には届かない
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_b"),
            Path(prop_id),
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
    for rx in [&mut rx_a, &mut rx_b] {
        let f = rx.try_recv().expect("当事者に停戦却下通知が届くべきです");
        let ev: serde_json::Value = serde_json::from_slice(&f[1..]).unwrap();
        assert_eq!(ev["type"], "ceasefire_rejected");
        assert_eq!(ev["from_faction_name"], "停戦国A");
        assert_eq!(ev["to_faction_name"], "停戦国B");
        assert_eq!(ev["actor_user_id"], u_b);
    }
    assert!(rx_c.try_recv().is_err(), "第三者には停戦却下通知が届かない");
    let f_pub_rej = bcast_rx
        .try_recv()
        .expect("停戦却下時は公開ログ更新シグナルのみ全体ブロードキャストされるべきです");
    let ev_pub_rej: serde_json::Value = serde_json::from_slice(&f_pub_rej[1..]).unwrap();
    assert_eq!(ev_pub_rej["type"], "public_log_updated");
    assert!(bcast_rx.try_recv().is_err(), "ceasefire_rejected は全体ブロードキャストされない");

    // 3) 再提案して停戦成立 -> ceasefire_scheduled が全体ブロードキャストされ両勢力名を含む
    // テスト内で停戦却下直後の再提案を検証するため、却下クールダウンをリセットする
    state.ceasefire_reject_cooldown.clear();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_a"),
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
    while bcast_rx.try_recv().is_ok() {}
    let prop_id2: i64 =
        sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ?")
            .bind(fid_a)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_cf_b"),
            Path(prop_id2),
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
    let f_acc = bcast_rx.try_recv().expect("停戦成立は全体ブロードキャストされるべきです");
    let ev_acc: serde_json::Value = serde_json::from_slice(&f_acc[1..]).unwrap();
    assert_eq!(ev_acc["type"], "ceasefire_scheduled");
    assert_eq!(ev_acc["from_faction_name"], "停戦国A");
    assert_eq!(ev_acc["to_faction_name"], "停戦国B");
    assert_eq!(ev_acc["actor_user_id"], u_b);
}

#[tokio::test]
async fn preparation_phase_blocks_all_faction_and_diplomacy_mutations() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _l1 = insert_test_user(&state.pool, "prep_l1", "tok_prep_l1").await;
    let _l2 = insert_test_user(&state.pool, "prep_l2", "tok_prep_l2").await;
    let m1 = insert_test_user(&state.pool, "prep_m1", "tok_prep_m1").await;
    let solo = insert_test_user(&state.pool, "prep_solo", "tok_prep_solo").await;
    let addr_for = |last_octet: u8| -> SocketAddr {
        format!("127.0.0.{}:12345", last_octet).parse().unwrap()
    };

    create_faction(
        ConnectInfo(addr_for(1)),
        State(state.clone()),
        auth_headers("tok_prep_l1"),
        Json(CreateFactionPayload { name: "準備制限国A".into(), color_id: 1, x: Some(99), y: Some(1), expected_ap_cost: None }),
    )
    .await;
    create_faction(
        ConnectInfo(addr_for(2)),
        State(state.clone()),
        auth_headers("tok_prep_l2"),
        Json(CreateFactionPayload { name: "準備制限国B".into(), color_id: 2, x: Some(99), y: Some(2), expected_ap_cost: None }),
    )
    .await;
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '準備制限国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '準備制限国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    join_faction(
        ConnectInfo(addr_for(3)),
        State(state.clone()),
        auth_headers("tok_prep_m1"),
        Path(fid_a),
    )
    .await;

    let now = crate::db::now_rfc3339();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (?, ?, ?)")
        .bind(fid_a)
        .bind(solo)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    let req_id: i64 = sqlx::query_scalar(
        "SELECT id FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(fid_a)
    .bind(solo)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fid_a.min(fid_b))
    .bind(fid_a.max(fid_b))
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at) VALUES (1, ?, ?, ?, ?)",
    )
    .bind(fid_b)
    .bind(fid_a)
    .bind(_l2)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let prop_id: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_b)
    .bind(fid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 準備フェーズへ移行すると、全勢力・外交操作が 403 Forbidden になること
    *state.phase_override.write() = Some(SeasonPhase::Preparation);

    assert_eq!(
        create_faction(
            ConnectInfo(addr_for(10)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Json(CreateFactionPayload { name: "準備作成不可国".into(), color_id: 9, x: Some(99), y: Some(9), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_for(11)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request_join_faction(
            ConnectInfo(addr_for(12)),
            State(state.clone()),
            auth_headers("tok_prep_solo"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        accept_join_request(
            ConnectInfo(addr_for(13)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, req_id)),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        reject_join_request(
            ConnectInfo(addr_for(14)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, req_id)),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        leave_faction(
            ConnectInfo(addr_for(15)),
            State(state.clone()),
            auth_headers("tok_prep_m1"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        kick_member(
            ConnectInfo(addr_for(16)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(fid_a),
            kick_payload(&state.pool, fid_a, m1).await,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_member_permissions(
            ConnectInfo(addr_for(17)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path((fid_a, m1)),
            Json(UpdatePermissionsPayload {
                is_vice_leader: true,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_faction_settings(
            ConnectInfo(addr_for(19)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(fid_a),
            Json(FactionSettingsPayload {
                allow_auto_paint: Some(false),
                allow_member_declare_war: None,
                allow_member_recolor: None,
                join_policy: None,
                color_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(addr_for(20)),
            State(state.clone()),
            auth_headers("tok_prep_m1"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: None,
                target_layers: None,
                targets: None,
                strategy: None,
                strategy_faction_id: None,
                expected_faction_id: Some(1),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr_for(21)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Json(CeasefireProposePayload {
                target_faction_id: fid_b,
                terms: Vec::new(),
                counter_proposal_id: None,
            }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr_for(22)),
            State(state.clone()),
            auth_headers("tok_prep_l1"),
            Path(prop_id),
            Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn dissolve_faction_clears_board_chunks_diplomacy_and_notifies_members() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let u_leader = insert_test_user(&state.pool, "ds_leader", "tok_ds_leader").await;
    let u_member = insert_test_user(&state.pool, "ds_member", "tok_ds_member").await;
    let u_enemy = insert_test_user(&state.pool, "ds_enemy", "tok_ds_enemy").await;
    let u_other = insert_test_user(&state.pool, "ds_other", "tok_ds_other").await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_leader"),
            Json(CreateFactionPayload {
                name: "解散テスト藩".into(),
                color_id: 33,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '解散テスト藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_member"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_enemy"),
            Json(CreateFactionPayload {
                name: "交戦相手藩".into(),
                color_id: 34,
                x: Some(20),
                y: Some(20),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_enemy: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '交戦相手藩'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 領土・旧中核・戦争状態を設定する
    {
        let mut b = state.board.write();
        let idx2 = b.idx(11, 10);
        b.cells[idx2].faction_id = fid as u16;
        b.cells[idx2].color_id = 33;
        b.cells[idx2].layers = 2;
        let idx_old = b.idx(12, 10);
        b.cells[idx_old].old_core_faction = fid as u16;
        b.cells[idx_old].set_old_core_ttl(5);
    }
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = if fid < fid_enemy {
        (fid, fid_enemy)
    } else {
        (fid_enemy, fid)
    };
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 非勢力主による解散は 403 で拒否される
    assert_eq!(
        dissolve_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_member"),
            Path(fid),
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let res = dissolve_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_ds_leader"),
        Path(fid),
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);

    // 1) DB の勢力・メンバー・戦争がクリアされ、タイムラプス履歴は残る
    let f_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
        .bind(fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f_cnt, 0);
    let hist_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_history WHERE faction_id = ?")
            .bind(fid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(hist_cnt, 1);
    let war_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a = ? OR faction_b = ?",
    )
    .bind(fid)
    .bind(fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_cnt, 0);
    let l_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u_leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let m_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(u_member)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(l_fid, 0);
    assert_eq!(m_fid, 0);

    // 2) 盤面と DB チャンクが両方クリアされる
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 0);
        assert_eq!(b.cells[b.idx(12, 10)].old_core_faction, 0);
    }
    let reloaded_chunks: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT chunk_id, data FROM chunks WHERE season_id = 1")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    let mut reloaded_board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (cid, bytes) in reloaded_chunks {
        reloaded_board.load_chunk_bytes(cid as usize, &bytes).unwrap();
    }
    assert_eq!(reloaded_board.cells[reloaded_board.idx(10, 10)].faction_id, 0);
    assert_eq!(reloaded_board.cells[reloaded_board.idx(11, 10)].faction_id, 0);
    assert_eq!(reloaded_board.cells[reloaded_board.idx(12, 10)].old_core_faction, 0);

    // 3) メンバー通知は非操作者のみに保存され、イベントに dissolved / actor_user_id が含まれる
    let m_notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '勢力解散'",
    )
    .bind(u_member)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let l_notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND title = '勢力解散'",
    )
    .bind(u_leader)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(m_notif_cnt, 1);
    assert_eq!(l_notif_cnt, 0);

    let f_ev = bcast_rx.try_recv().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&f_ev[1..]).unwrap();
    assert_eq!(ev["type"], "faction_deleted");
    assert_eq!(ev["reason"], "dissolved");
    assert_eq!(ev["actor_user_id"], u_leader);

    // 4) 解放された色枠・勢力名を別ユーザーが再利用できる
    let _ = u_enemy;
    let _ = u_other;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_ds_other"),
            Json(CreateFactionPayload {
                name: "解散テスト藩".into(),
                color_id: 33,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn ceasefire_duration_rules_validation_and_truce_creation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // デフォルト停戦期間は 20 Tick
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 20);

    // GameRulesConfig バリデーション確認 (0..=1000)
    let mut valid_zero = crate::board::GameRulesConfig::default();
    valid_zero.ceasefire_duration_ticks = 0;
    assert!(valid_zero.validate().is_ok());

    let mut valid_max = crate::board::GameRulesConfig::default();
    valid_max.ceasefire_duration_ticks = 1000;
    assert!(valid_max.validate().is_ok());

    let mut invalid_over = crate::board::GameRulesConfig::default();
    invalid_over.ceasefire_duration_ticks = 1001;
    assert!(invalid_over.validate().is_err());

    // 管理者 API で停戦期間を変更できること（不正値 1001 は 400、有効値 5 は 200）
    state.cache_admin_session(
        "adm_truce_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    let mut adm_headers = HeaderMap::new();
    adm_headers.insert("x-admin-token", HeaderValue::from_static("adm_truce_tok"));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let bad_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(invalid_over),
    )
    .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let mut rules_5 = crate::board::GameRulesConfig::default();
    rules_5.ceasefire_duration_ticks = 5;
    let ok_resp = admin_update_rules_config(
        ConnectInfo(addr),
        State(state.clone()),
        adm_headers.clone(),
        Json(rules_5),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(state.current_game_rules().ceasefire_duration_ticks, 5);

    // 2勢力を作成し、戦争 → 停戦提案 → 承認で残り 5 Tick の停戦期間が作成される
    let _u1 = insert_test_user(&state.pool, "truce_u1", "tok_truce_1").await;
    let _u2 = insert_test_user(&state.pool, "truce_u2", "tok_truce_2").await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_1"),
            Json(CreateFactionPayload { name: "停戦国A".into(), color_id: 1, x: Some(90), y: Some(1), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_2"),
            Json(CreateFactionPayload { name: "停戦国B".into(), color_id: 2, x: Some(90), y: Some(2), expected_ap_cost: None }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let f1: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let f2: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '停戦国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let (fa, fb) = crate::db::war_pair(f1 as u16, f2 as u16);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let prop_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_truce_1"),
        Json(CeasefireProposePayload { target_faction_id: f2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?")
        .bind(f1)
        .bind(f2)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let resp_acc = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_truce_2"),
        Path(prop_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(resp_acc.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_acc.into_body(), usize::MAX).await.unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let persisted: String = sqlx::query_scalar(
        "SELECT message FROM user_notifications WHERE kind = 'ceasefire' AND title = '停戦予定' AND is_read = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(accepted["accepted"], true);
    assert_eq!(accepted["notification_message"], persisted);

    let ev: serde_json::Value = serde_json::from_slice(&bcast_rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(ev["type"], "ceasefire_scheduled");
    assert_eq!(ev["effective_in"], 30);
    advance_ceasefires(&state, 29).await;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(),1);
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();

    let dip_resp = get_diplomacy(
        ConnectInfo(addr),
        State(state.clone()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(dip_resp.status(), StatusCode::OK);
    let dip_bytes = axum::body::to_bytes(dip_resp.into_body(), usize::MAX).await.unwrap();
    let dip_json: serde_json::Value = serde_json::from_slice(&dip_bytes).unwrap();
    let truces = dip_json["truces"].as_array().unwrap();
    assert_eq!(truces.len(), 1);
    assert_eq!(truces[0]["faction_a"], fa);
    assert_eq!(truces[0]["faction_b"], fb);
    assert_eq!(truces[0]["remaining_ticks"], 5);

    // 停戦期間を 0 に設定した場合は新規停戦に truces が登録されないこと
    state.ceasefire_accept_cooldown.clear();
    let mut rules_0 = crate::board::GameRulesConfig::default();
    rules_0.ceasefire_duration_ticks = 0;
    assert_eq!(
        admin_update_rules_config(
            ConnectInfo(addr),
            State(state.clone()),
            adm_headers,
            Json(rules_0),
        )
        .await
        .status(),
        StatusCode::OK
    );
    sqlx::query("DELETE FROM diplomacy_truces")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_1"),
            Json(CeasefireProposePayload { target_faction_id: f2, terms: Vec::new(), counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_id2: i64 = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?")
        .bind(f1)
        .bind(f2)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_truce_2"),
            Path(prop_id2),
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
    advance_ceasefires(&state, 30).await;
    let truce_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truce_cnt, 0, "ceasefire_duration_ticks=0 の場合は停戦期間レコードが作られないべきです");
}

#[tokio::test]
async fn get_diplomacy_resolves_attacker_defender_and_handles_unknown_or_invalid() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let base = Utc::now();
    let ts1 = (base - chrono::Duration::seconds(10)).to_rfc3339();
    let ts2 = (base - chrono::Duration::seconds(20)).to_rfc3339();
    let ts3 = (base - chrono::Duration::seconds(30)).to_rfc3339();
    let ts4 = (base - chrono::Duration::seconds(40)).to_rfc3339();

    // 1. attacker = faction_a (10)
    // 2. attacker = faction_b (21)
    // 3. attacker = NULL（判定不能）
    // 4. attacker = 999（不整合値 -> NULL フォールバック）
    for (fa, fb, att, a_cap, b_cap, ts) in [
        (10i64, 11i64, Some(10i64), 12i64, 3i64, ts1),
        (20, 21, Some(21), 4, 9, ts2),
        (30, 31, None, 7, 2, ts3),
        (40, 41, Some(999), 0, 0, ts4),
    ] {
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, started_at) VALUES (1, ?, ?, ?, ?, ?, ?)",
        )
        .bind(fa)
        .bind(fb)
        .bind(att)
        .bind(a_cap)
        .bind(b_cap)
        .bind(&ts)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let wars = json["wars"].as_array().unwrap();
    assert_eq!(wars.len(), 4);

    assert_eq!(wars[0]["faction_a"], 10);
    assert_eq!(wars[0]["faction_b"], 11);
    assert_eq!(wars[0]["attacker_faction_id"], 10);
    assert_eq!(wars[0]["defender_faction_id"], 11);
    assert_eq!(wars[0]["faction_a_captures"], 12);
    assert_eq!(wars[0]["faction_b_captures"], 3);

    assert_eq!(wars[1]["faction_a"], 20);
    assert_eq!(wars[1]["faction_b"], 21);
    assert_eq!(wars[1]["attacker_faction_id"], 21);
    assert_eq!(wars[1]["defender_faction_id"], 20);
    assert_eq!(wars[1]["faction_a_captures"], 4);
    assert_eq!(wars[1]["faction_b_captures"], 9);

    assert_eq!(wars[2]["faction_a"], 30);
    assert_eq!(wars[2]["faction_b"], 31);
    assert!(wars[2]["attacker_faction_id"].is_null());
    assert!(wars[2]["defender_faction_id"].is_null());
    assert_eq!(wars[2]["faction_a_captures"], 7);
    assert_eq!(wars[2]["faction_b_captures"], 2);

    assert_eq!(wars[3]["faction_a"], 40);
    assert_eq!(wars[3]["faction_b"], 41);
    assert!(wars[3]["attacker_faction_id"].is_null());
    assert!(wars[3]["defender_faction_id"].is_null());
    assert_eq!(wars[3]["faction_a_captures"], 0);
    assert_eq!(wars[3]["faction_b_captures"], 0);
}

#[tokio::test]
async fn update_auto_paint_strategy_validation_and_war_end_resets() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let uid_a = insert_test_user(&state.pool, "st_a", "tok_st_a").await;
    let uid_a2 = insert_test_user(&state.pool, "st_a2", "tok_st_a2").await;
    let _uid_b = insert_test_user(&state.pool, "st_b", "tok_st_b").await;
    let _uid_c = insert_test_user(&state.pool, "st_c", "tok_st_c").await;
    let mut ip_seq = 1u16;
    let mut next_addr = || -> SocketAddr {
        ip_seq += 1;
        SocketAddr::from(([127, 0, 1, (ip_seq & 0xff) as u8], 10000))
    };

    for (tok, name, cid, x) in [
        ("tok_st_a", "StratA", 1, 10),
        ("tok_st_b", "StratB", 2, 40),
        ("tok_st_c", "StratC", 3, 70),
    ] {
        assert_eq!(
            create_faction(
                ConnectInfo(next_addr()),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: name.into(),
                    color_id: cid,
                    x: Some(x),
                    y: Some(10),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratA'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratB'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_c: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratC'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Path(fid_a),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 1. 平時: invade は 400、defend の自勢力/不存在勢力指定は 400、他勢力指定は 200
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Invade),
                strategy_faction_id: Some(0),
                expected_faction_id: Some(fid_a),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_a),
                expected_faction_id: Some(fid_a),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(9999),
                expected_faction_id: Some(fid_a),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a2"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_b),
                expected_faction_id: Some(fid_a),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 2. A-B 開戦（1国戦争）: invade で B を指定しても単一相手のため strategy_faction_id は 0 に正規化
    let now = Utc::now().to_rfc3339();
    let (fa, fb) = crate::db::war_pair(fid_a as u16, fid_b as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();

    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(AutoPaintConfigPayload {
                enabled: Some(true),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(1),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Invade),
                strategy_faction_id: Some(fid_c),
                expected_faction_id: Some(fid_a),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let one_war_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Invade),
            strategy_faction_id: Some(fid_b),
            expected_faction_id: Some(fid_a),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(one_war_res.status(), StatusCode::OK);
    let one_war_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(one_war_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(one_war_json["auto_paint_strategy"], "invade");
    assert_eq!(one_war_json["auto_paint_strategy_faction_id"], 0);

    // 3. A-C 開戦（2国戦争）: invade + fid_b 指定がそのまま保存され get_me に反映される
    let (fa2, fc2) = crate::db::war_pair(fid_a as u16, fid_c as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa2).bind(fc2).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();

    let two_war_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::All),
            target_layers: Some(1),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Invade),
            strategy_faction_id: Some(fid_b),
            expected_faction_id: Some(fid_a),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(two_war_res.status(), StatusCode::OK);
    let me_res = get_me(ConnectInfo(next_addr()), State(state.clone()), auth_headers("tok_st_a")).await;
    let me_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(me_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(me_json["auto_paint_strategy"], "invade");
    assert_eq!(me_json["auto_paint_strategy_faction_id"], fid_b);

    // 4. B と停戦承諾 → st_a は C との戦争が残るため invade 維持 + 対象のみ 0 にクリア、st_a2 の defend は維持
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload { target_faction_id: fid_b, terms: Vec::new(), counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ab: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_b)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_b"),
            Path(prop_ab),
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
    advance_ceasefires(&state, 30).await;
    let (st_after_ab, tgt_after_ab): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_ab, "invade");
    assert_eq!(tgt_after_ab, 0);

    let (def_st_ab, def_tgt_ab): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_ab, "defend");
    assert_eq!(def_tgt_ab, fid_b);

    // 5. C とも停戦承諾 → 戦争相手 0 になり st_a は default / 0 へ自動リセット（st_a2 の defend は維持）
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload { target_faction_id: fid_c, terms: Vec::new(), counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ac: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_c)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_c"),
            Path(prop_ac),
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
    advance_ceasefires(&state, 30).await;
    let (st_after_ac, tgt_after_ac): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_ac, "default");
    assert_eq!(tgt_after_ac, 0);

    // 6. B と再戦・invade 設定中に B を解散滅亡させる → st_a は default / 0 へ、st_a2 の defend は維持しつつ target=0 へクリア
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_b).bind(uid_a).execute(&state.pool).await.unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::dissolve_faction_in_tx(&mut tx, 1, fid_b).await.unwrap();
        tx.commit().await.unwrap();
    }
    let (st_after_dis, tgt_after_dis): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_dis, "default");
    assert_eq!(tgt_after_dis, 0);

    let (def_st_dis, def_tgt_dis): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_dis, "defend");
    assert_eq!(def_tgt_dis, 0);

    // 7. C と再戦・invade/defend 設定中に C を併合消滅させる → st_a は default / 0 へ、st_a2 の defend は維持しつつ target=0 へクリア
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa2).bind(fc2).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_c).bind(uid_a).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_c).bind(uid_a2).execute(&state.pool).await.unwrap();
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::annex_faction_in_tx(&mut tx, 1, fid_c, fid_a)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let (st_after_anx, tgt_after_anx): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_after_anx, "default");
    assert_eq!(tgt_after_anx, 0);

    let (def_st_anx, def_tgt_anx): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a2)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(def_st_anx, "defend");
    assert_eq!(def_tgt_anx, 0);

    // 8. 2国戦争（B・C）で「侵攻: B」を設定中、Cと停戦してBのみ（1勢力）になった際に strategy_faction_id が 0 へ正規化されること
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa).bind(fb).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    // 解散済みの C の代わりに新勢力 D を立てて A-D 開戦
    let uid_d = insert_test_user(&state.pool, "st_d", "tok_st_d").await;
    assert_eq!(
        create_faction(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_d"),
            Json(CreateFactionPayload {
                name: "StratD".into(),
                color_id: 4,
                x: Some(80),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_d: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = 'StratD'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let (fa_d, fd_a) = crate::db::war_pair(fid_a as u16, fid_d as u16);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, ?, ?, ?, ?)")
        .bind(fa_d).bind(fd_a).bind(fid_a).bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_b).bind(uid_a).execute(&state.pool).await.unwrap();
    // A-D 停戦 → Aの残存戦争は B のみ（1件）になるため strategy='invade' 維持で strategy_faction_id=0 に正規化
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_a"),
            Json(CeasefireProposePayload { target_faction_id: fid_d, terms: Vec::new(), counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_ad: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE from_faction_id = ? AND to_faction_id = ?",
    )
    .bind(fid_a)
    .bind(fid_d)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        respond_ceasefire(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_d"),
            Path(prop_ad),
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
    advance_ceasefires(&state, 30).await;
    let (st_one_war, tgt_one_war): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(st_one_war, "invade");
    assert_eq!(tgt_one_war, 0);

    // 9. 無所属ユーザーは enabled: false でも strategy: Defend を保存すると 400 になること
    let _uid_unaff = insert_test_user(&state.pool, "st_unaff", "tok_st_unaff").await;
    let _ = uid_d;
    assert_eq!(
        update_auto_paint(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_st_unaff"),
            Json(AutoPaintConfigPayload {
                enabled: Some(false),
                pct: Some(50),
                ap_mode: None,
                reserve_ap: None,
                mode: Some(crate::board::AutoPaintMode::All),
                target_layers: Some(0),
                targets: None,
                strategy: Some(crate::board::AutoPaintStrategy::Defend),
                strategy_faction_id: Some(fid_a),
                expected_faction_id: Some(0),
                base_version: None,
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 10. 通常モードで defend（対象勢力指定あり）を保存した後、範囲モード（targeted）へ切替・保存しても通常用方針が保持され、
    //     さらに範囲モードのリクエスト内に strategy 指定が含まれていても既存方針は上書きされないこと
    sqlx::query("UPDATE users SET auto_paint_strategy = 'defend', auto_paint_strategy_faction_id = ? WHERE id = ?")
        .bind(fid_d).bind(uid_a).execute(&state.pool).await.unwrap();
    let targeted_res = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(0),
            targets: Some((crate::board::AutoPaintTargets {
                alliance_support: None,
                rects: vec![crate::board::AutoPaintRect {
                    x1: 10,
                    y1: 10,
                    x2: 11,
                    y2: 11,
                    color_id: None,
                }],
                cells: vec![],
            }).into()),
            strategy: None,
            strategy_faction_id: None,
            expected_faction_id: Some(fid_a),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(targeted_res.status(), StatusCode::OK);
    let targeted_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(targeted_res.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(targeted_json["auto_paint_mode"], "targeted");
    assert_eq!(targeted_json["auto_paint_strategy"], "defend");
    assert_eq!(targeted_json["auto_paint_strategy_faction_id"], fid_d);

    let targeted_override_attempt = update_auto_paint(
        ConnectInfo(next_addr()),
        State(state.clone()),
        auth_headers("tok_st_a"),
        Json(AutoPaintConfigPayload {
            enabled: Some(true),
            pct: Some(50),
            ap_mode: None,
            reserve_ap: None,
            mode: Some(crate::board::AutoPaintMode::Targeted),
            target_layers: Some(0),
            targets: None,
            strategy: Some(crate::board::AutoPaintStrategy::Default),
            strategy_faction_id: Some(0),
            expected_faction_id: Some(fid_a),
            base_version: None,
        }),
    )
    .await;
    assert_eq!(targeted_override_attempt.status(), StatusCode::OK);
    let (kept_st, kept_fid): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
    )
    .bind(uid_a)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(kept_st, "defend");
    assert_eq!(kept_fid, fid_d);
}

#[tokio::test]
async fn secede_from_faction_creates_new_faction_updates_board_starts_war_and_enforces_guards() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let leader = insert_test_user(&state.pool, "sec_leader", "tok_sec_l").await;
    let rebel = insert_test_user(&state.pool, "sec_rebel", "tok_sec_r").await;
    let bystander = insert_test_user(&state.pool, "sec_bystander", "tok_sec_b").await;
    let addr_l: SocketAddr = "198.51.100.11:12345".parse().unwrap();
    let addr_r: SocketAddr = "198.51.100.12:12345".parse().unwrap();
    let addr_b: SocketAddr = "198.51.100.13:12345".parse().unwrap();

    // 勢力設立 (10,10)
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sec_l"),
            Json(CreateFactionPayload {
                name: "本国藩".into(),
                color_id: 2,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    assert_eq!(
        join_faction(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        join_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sec_b"),
            Path(orig_fid),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // rebel 用に中核1マス(11,10, 層4)＋非中核5マス(12..=16, 10, 層3)を配置
    {
        let mut b = state.board.write();
        let idx_c = b.idx(11, 10);
        b.cells[idx_c].faction_id = orig_fid as u16;
        b.cells[idx_c].color_id = 2;
        b.cells[idx_c].layers = 4;
        b.cells[idx_c].set_core(true);
        b.set_painter_in_place(11, 10, rebel as u32);
        b.mark_chunk_dirty(11, 10);
        for x in 12usize..=16 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 2;
            b.cells[idx].layers = 3;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 7, core_count = 2 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    let sid = state.current_season_id();
    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_l = state.board.read().preview_secession(orig_fid as u16, leader as u32, min_pct, max_pct);
    let prev_b = state.board.read().preview_secession(orig_fid as u16, bystander as u32, min_pct, max_pct);
    let prev_r = state.board.read().preview_secession(orig_fid as u16, rebel as u32, min_pct, max_pct);
    let confirm_l = crate::api::secession::secession_confirmation_token("tok_sec_l", sid, leader, orig_fid, min_pct, max_pct, prev_l.estimated_min_secede_cells, prev_l.estimated_max_secede_cells);
    let confirm_b = crate::api::secession::secession_confirmation_token("tok_sec_b", sid, bystander, orig_fid, min_pct, max_pct, prev_b.estimated_min_secede_cells, prev_b.estimated_max_secede_cells);
    let confirm_r = crate::api::secession::secession_confirmation_token("tok_sec_r", sid, rebel, orig_fid, min_pct, max_pct, prev_r.estimated_min_secede_cells, prev_r.estimated_max_secede_cells);

    // 1) 勢力主は独立拒否 (400)
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sec_l"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "違法独立".into(),
                expected_ap_cost: Some(500),
                color_id: 9,
                confirmation_token: Some(confirm_l),
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // キャッシュだけに残ったセッションでは別利用者のAPを返さない。
    let preview_uid = state.resolve_active_user_session("tok_sec_b").await.unwrap();
    state.cache_user_session("stale_preview".into(), preview_uid, Utc::now().timestamp() + 3600);
    let stale = preview_secession(
        ConnectInfo(addr_b), State(state.clone()), auth_headers("stale_preview"), Path(orig_fid),
    ).await;
    assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
    {
        let _writing = state.action_mutex.lock().await;
        let unstable = preview_secession(
            ConnectInfo(addr_b), State(state.clone()), auth_headers("tok_sec_b"), Path(orig_fid),
        ).await;
        assert_eq!(unstable.status(), StatusCode::CONFLICT);
    }

    // 評価が盤面読み取りを待つ間に、盤面世代を変えず領土割合だけを更新する。
    {
        let board = state.board.clone();
        let (ready, locked) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let hold = tokio::task::spawn_blocking(move || {
            let _guard = board.write();
            ready.send(()).unwrap();
            wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        });
        locked.await.unwrap();
        let permits = state.encirclement_diag_sem.available_permits();
        let before = state.current_game_rules().secession_territory_min_pct;
        let preview = preview_secession(
            ConnectInfo(addr_b), State(state.clone()), auth_headers("tok_sec_b"), Path(orig_fid),
        );
        let change = async {
            while state.encirclement_diag_sem.available_permits() == permits {
                tokio::task::yield_now().await;
            }
            state.game_rules.write().secession_territory_min_pct = before + 1;
            release.send(()).unwrap();
        };
        let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(preview, change)
        }).await.unwrap();
        hold.await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        state.game_rules.write().secession_territory_min_pct = before;
    }

    // 2) 記録マス0の bystander はプレビュー不可・実行 400
    let prev_b = preview_secession(
        ConnectInfo(addr_b),
        State(state.clone()),
        auth_headers("tok_sec_b"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_b.status(), StatusCode::OK);
    let prev_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_b.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prev_b_json["can_secede"], false);
    assert_eq!(prev_b_json["secedable_cells"], 0);

    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sec_b"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "無マス独立".into(),
                expected_ap_cost: Some(500),
                color_id: 9,
                confirmation_token: Some(confirm_b.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    // 3) 既存色重複は 409 Conflict
    assert_eq!(
        secede_from_faction(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "反乱軍".into(),
                expected_ap_cost: Some(500),
                color_id: 2,
                confirmation_token: Some(confirm_r.clone()),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 4) rebel プレビュー確認 & 正常分離独立（分離独立前に自動塗り設定を入れておき、独立後にリセットされることも検証）
    sqlx::query(
        "UPDATE users SET auto_paint_enabled = 1, auto_paint_mode = 'targeted', auto_paint_targets = '{\"rects\":[{\"x1\":10,\"y1\":10,\"x2\":12,\"y2\":12}],\"cells\":[]}', auto_paint_strategy = 'invade', auto_paint_strategy_faction_id = 99 WHERE id = ?",
    )
    .bind(rebel)
    .execute(&state.pool)
    .await
    .unwrap();

    // 地盤・期間を満たしてもAP不足なら直接実行できず、所属と残高は維持される。
    state.game_rules.write().secession_min_cluster = 6;
    sqlx::query("UPDATE membership_clock SET ticks = ticks + 30")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE users SET ap = 499 WHERE id = ?")
        .bind(rebel).execute(&state.pool).await.unwrap();
    let denied = secede_from_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "独立連邦".into(),
            expected_ap_cost: Some(500),
            color_id: 18,
            confirmation_token: Some(confirm_r.clone()),
        }),
    ).await;
    assert_eq!(denied.status(), StatusCode::CONFLICT);
    let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
        .bind(rebel).fetch_one(&state.pool).await.unwrap();
    assert_eq!(unchanged, (orig_fid, 499));

    // 独立後の塗り検証用に100 AP残す。
    sqlx::query("UPDATE users SET ap = 600 WHERE id = ?")
        .bind(rebel).execute(&state.pool).await.unwrap();
    let prev_r = preview_secession(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_r.status(), StatusCode::OK);
    let prev_r_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_r.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(prev_r_json["largest_cluster"], 6);
    assert_eq!(prev_r_json["membership_ticks"], 30);
    assert_eq!(prev_r_json["can_secede"], true);
    assert_eq!(prev_r_json["secedable_cells"], 6);
    assert_eq!(prev_r_json["secession_min_pct"], 25);
    assert_eq!(prev_r_json["secession_max_pct"], 75);
    assert_eq!(prev_r_json["estimated_min_secede_cells"], 2);
    assert_eq!(prev_r_json["estimated_max_secede_cells"], 5);
    assert_eq!(prev_r_json["fixed_core_count"], 1);
    assert_eq!(prev_r_json["origin_would_extinct"], false);

    // 残高は十分でも、表示後に消費APが変わった場合は再確認が必要。
    assert_eq!(prev_r_json["secession_ap_cost"], 500);
    let prev_r_token = prev_r_json["confirmation_token"].as_str().unwrap().to_string();
    assert_eq!(prev_r_token, confirm_r);

    let version_before = state.user_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire);
    let (tx1, mut rx1) = tokio::sync::mpsc::channel(32);
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(32);
    state.register_ws_user_sender(rebel, "tok_sec_r".into(), tx1);
    state.register_ws_user_sender(rebel, "tok_sec_r".into(), tx2);
    state.game_rules.write().secession_ap_cost = 501;
    for expected_ap_cost in [Some(500), None] {
        let response = secede_from_faction(
            ConnectInfo(addr_r), State(state.clone()), auth_headers("tok_sec_r"), Path(orig_fid),
            Json(SecedePayload {
                name: "独立連邦".into(),
                color_id: 18,
                expected_ap_cost,
                confirmation_token: Some(prev_r_token.clone()),
            }),
        ).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel).fetch_one(&state.pool).await.unwrap();
        assert_eq!(unchanged, (orig_fid, 600));
    }
    assert_eq!(state.user_ap_sync_seq.load(std::sync::atomic::Ordering::Acquire), version_before);
    assert!(rx1.try_recv().is_err() && rx2.try_recv().is_err());
    state.game_rules.write().secession_ap_cost = 500;

    // 非アクティブフェーズ中はプレビューAPIも can_secede=false と理由を返すこと
    for (phase, expected_reason) in [
        (SeasonPhase::Preparation, "準備フェーズ中は分離独立できません"),
        (SeasonPhase::Frozen, "凍結フェーズ中は分離独立できません"),
    ] {
        *state.phase_override.write() = Some(phase);
        let prev_locked = preview_secession(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Path(orig_fid),
        )
        .await;
        assert_eq!(prev_locked.status(), StatusCode::OK);
        let prev_locked_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(prev_locked.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(prev_locked_json["can_secede"], false);
        assert_eq!(prev_locked_json["block_reason"], expected_reason);
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 分離直前に母国へ同盟国を追加。開戦時点の通知先は古い外交一覧に依存させない。
    sqlx::query("INSERT INTO users (id, username, password_hash, faction_id, created_at)
                 VALUES (730, 'ally_member', 'h', 42, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                 VALUES (42, 1, '同盟国', 42, 730, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (42, 730, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (7, 1, '防衛同盟', 7)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 7, ?), (1, 7, 42)")
        .bind(orig_fid).execute(&state.pool).await.unwrap();
    let mut bcast_rx = state.broadcast_tx.subscribe();
    let sec_resp = secede_from_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "独立連邦".into(),
            expected_ap_cost: Some(500),
            color_id: 18,
            confirmation_token: Some(prev_r_token),
        }),
    )
    .await;
    assert_eq!(sec_resp.status(), StatusCode::CREATED);
    let sec_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(sec_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let new_fid = sec_json["id"].as_i64().unwrap();
    let remaining_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = ?")
        .bind(rebel).fetch_one(&state.pool).await.unwrap();
    assert_eq!(remaining_ap, 100);
    for rx in [&mut rx1, &mut rx2] {
        let frame = rx.try_recv().unwrap();
        let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        assert_eq!(event["type"], "ap_synced");
        assert_eq!(event["ap"], remaining_ap);
        assert_eq!(event["ap_version"], version_before + 1);
    }
    let seceded_cells = sec_json["seceded_cells"].as_i64().unwrap();
    assert!((2..=5).contains(&seceded_cells), "seceded_cells={}", seceded_cells);
    assert_eq!(sec_json["war_declared"], true);
    assert_eq!(sec_json["origin_extinct"], false);

    // 分離独立後は旧勢力の自動塗り設定がすべて安全にリセットされていること
    let (ap_en, ap_mode, ap_targets, ap_strat, ap_sfid): (i64, String, String, String, i64) =
        sqlx::query_as(
            "SELECT auto_paint_enabled, auto_paint_mode, auto_paint_targets, auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE id = ?",
        )
        .bind(rebel)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_en, 0);
    assert_eq!(ap_mode, "all");
    assert_eq!(ap_targets, "{}");
    assert_eq!(ap_strat, "default");
    assert_eq!(ap_sfid, 0);

    // 新勢力のパラメータ（初期中核使用済み・保護期間0）確認＆元勢力の防衛参戦で保護も解除されること
    let (init_used, prot, terr, cores): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT initial_core_used, protection_remaining_ticks, territory_count, core_count FROM factions WHERE id = ?",
    )
    .bind(new_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        init_used,
        state
            .current_game_rules()
            .initial_core_quota
            .max(crate::board::MAX_INITIAL_CORE_QUOTA) as i64
    );
    assert_eq!(prot, 0);
    assert_eq!(terr, seceded_cells);
    assert!(cores >= 1);
    let orig_prot: i64 = sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id = ?")
        .bind(orig_fid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(orig_prot, 0, "分離独立時は元勢力も防衛参戦により保護が解除される");

    let faction_logs: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "SELECT user_id, target_faction_id, visibility, summary FROM player_logs
         WHERE season_id = 1 AND category = 'faction' AND faction_id = ?",
    )
    .bind(new_fid)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        faction_logs,
        vec![(
            rebel,
            orig_fid,
            crate::db::LOG_VISIBILITY_PUBLIC,
            "勢力「本国藩」から勢力「独立連邦」が独立した".into(),
        )]
    );

    let sec_log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE category = 'diplomacy' AND faction_id = ? ORDER BY id DESC LIMIT 1",
    )
    .bind(new_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        sec_log_summary,
        format!(
            "勢力「本国藩」から {} マスで分離独立し、勢力「独立連邦」を設立して開戦した",
            seceded_cells
        )
    );
    assert!(!sec_log_summary.contains("うち中核") && !sec_log_summary.contains("をもって"));

    // 盤面反映確認（新勢力に持ち出されたマスは層数1へリセット＆塗りプレイヤー維持、残余分は塗り記録クリア）
    {
        let b = state.board.read();
        let mut moved_cnt = 0;
        let mut cleared_rem_cnt = 0;
        for x in 11usize..=16 {
            let c = b.cells[b.idx(x, 10)];
            if c.faction_id == new_fid as u16 {
                moved_cnt += 1;
                assert_eq!(c.color_id, 18);
                assert_eq!(c.layers, 1);
                assert_eq!(b.painter_at(x, 10), rebel as u32);
            } else {
                assert_eq!(c.faction_id, orig_fid as u16);
                assert_eq!(b.painter_at(x, 10), 0);
                cleared_rem_cnt += 1;
            }
        }
        assert_eq!(moved_cnt as i64, seceded_cells);
        assert_eq!(cleared_rem_cnt as i64, 6 - seceded_cells);
    }

    // 元勢力との自動開戦レコード確認
    let (fa, fb) = war_pair(new_fid as u16, orig_fid as u16);
    let att_fid: i64 = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id = 1 AND faction_a = ? AND faction_b = ?",
    )
    .bind(fa)
    .bind(fb)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(att_fid, new_fid);

    // イベント配信確認
    let mut saw_seceded = false;
    let mut saw_war = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "faction_seceded" {
                saw_seceded = true;
            } else if ev["type"] == "war_declared" && ev["attacker_faction_id"] == new_fid {
                assert_eq!(ev["attacker_allies"], serde_json::json!([]));
                assert_eq!(ev["defender_allies"], serde_json::json!([42]));
                saw_war = true;
            }
        }
    }
    assert!(saw_seceded && saw_war);
    let ally_notices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id=730 AND title='同盟国の防衛'"
    ).fetch_one(&state.pool).await.unwrap();
    assert_eq!(ally_notices, 1);

    // 管理者が後から initial_core_quota を最大値 (1000) へ引き上げても、分離独立勢力には初期中核枠が復活しないこと
    {
        let prev_rules = state.current_game_rules();
        let mut raised_rules = prev_rules;
        raised_rules.initial_core_quota = crate::board::MAX_INITIAL_CORE_QUOTA;
        *state.game_rules.write() = raised_rules;

        let core_x = {
            let mut b = state.board.write();
            let cx = (11usize..=16)
                .find(|&x| {
                    let c = b.cells[b.idx(x, 10)];
                    c.faction_id == new_fid as u16 && c.is_core()
                })
                .expect("分離独立勢力の中核マスが見つかりません");
            let target_idx = b.idx(cx, 11);
            b.cells[target_idx].terrain = 1;
            b.cells[target_idx].faction_id = 0;
            b.cells[target_idx].set_core(false);
            b.cells[target_idx].old_core_faction = 0;
            b.cells[target_idx].set_old_core_ttl(0);
            b.mark_chunk_dirty(cx, 11);
            cx
        };

        let reply = crate::ws::process_cell_action_for_user(
            &state,
            "127.0.0.1",
            rebel,
            crate::protocol::ClientActionMsg {
                x: core_x as u16,
                y: 11,
                mode: crate::board::ActionMode::Paint,
                color_id: 18,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
        )
        .await;
        assert_eq!(reply.first().copied(), Some(crate::protocol::OP_SERVER_ACTION_RESULT));
        assert_eq!(reply.get(1).copied(), Some(crate::protocol::STATUS_OK));

        {
            let b = state.board.read();
            let painted = b.cells[b.idx(core_x, 11)];
            assert_eq!(painted.faction_id, new_fid as u16);
            assert!(
                !painted.is_core(),
                "initial_core_quota 引き上げ後でも分離独立勢力の中核隣接空き地は即時中核化されないべきです"
            );
        }
        let used_after_paint: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = ?")
                .bind(new_fid)
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(used_after_paint, crate::board::MAX_INITIAL_CORE_QUOTA as i64);

        *state.game_rules.write() = prev_rules;
    }

    // クールダウン中は同ユーザーの新規勢力設立が 429 になること
    let _ = dissolve_faction(
        ConnectInfo(addr_r),
        State(state.clone()),
        auth_headers("tok_sec_r"),
        Path(new_fid),
    )
    .await;
    assert_eq!(
        create_faction(
            ConnectInfo(addr_r),
            State(state.clone()),
            auth_headers("tok_sec_r"),
            Json(CreateFactionPayload {
                name: "連続設立".into(),
                color_id: 21,
                x: Some(50),
                y: Some(50),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn get_diplomacy_caches_public_data_and_invalidates_on_ceasefire_mutation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(3);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let season_id = state.current_season_id();

    for (uid, uname, tok, fid, fname, cid) in [
        (1i64, "dip_a", "tok_dip_a", 1i64, "外交A", 1i64),
        (2i64, "dip_b", "tok_dip_b", 2i64, "外交B", 2i64),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, ?, unixepoch('2099-01-01T00:00:00Z'), ?)",
        )
        .bind(hash_session_token(tok))
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(fid)
        .bind(season_id)
        .bind(fname)
        .bind(cid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (?, 1, 2, 1, ?)",
    )
    .bind(season_id)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();
    let resp1 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp1.status(), StatusCode::OK);
    assert!(state.diplomacy_cache.read().is_some(), "初回取得後は外交公開キャッシュが保持されるべき");
    let cached_at_1 = state.diplomacy_cache.read().as_ref().unwrap().cached_at;

    let resp2 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let cached_at_2 = state.diplomacy_cache.read().as_ref().unwrap().cached_at;
    assert_eq!(cached_at_1, cached_at_2, "TTL 内の再取得はキャッシュを再利用するべき");

    let prop_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_dip_a"),
        Json(crate::api::diplomacy::CeasefireProposePayload {
            target_faction_id: 2,
            terms: Vec::new(),
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::OK);
    assert!(
        state.diplomacy_cache.read().is_none(),
        "停戦提案コミット後は外交公開キャッシュが無効化されるべき"
    );
    let resp3 = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp3.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(body3["ceasefire_proposals"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn respond_ceasefire_accept_marks_reverse_mutual_proposal_notification_read() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cf_u1', 'h', 30, 1, ?), (2, 'cf_u2', 'h', 30, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?)), (?, 2, ?, unixepoch(?))")
        .bind(hash_session_token("tok_cf1"))
        .bind(&now)
        .bind(&exp)
        .bind(hash_session_token("tok_cf2"))
        .bind(&now)
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?), (2, 1, 'F2', 2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1 -> 2, 2 -> 1 の双方から停戦提案を出す
    sqlx::query("CREATE TRIGGER fail_notice BEFORE INSERT ON user_notifications BEGIN SELECT RAISE(ABORT, 'test'); END")
        .execute(&state.pool).await.unwrap();
    let failed = propose_ceasefire(
        ConnectInfo("127.0.0.1:1001".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(count, 0);
    sqlx::query("DROP TRIGGER fail_notice").execute(&state.pool).await.unwrap();

    let p1 = propose_ceasefire(
        ConnectInfo("127.0.0.1:1001".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf1"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p1.status(), StatusCode::OK);
    let p2 = propose_ceasefire(
        ConnectInfo("127.0.0.1:1002".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 1, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p2.status(), StatusCode::OK);

    let pid_1_to_2: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 1 AND to_faction_id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let resp = respond_ceasefire(
        ConnectInfo("127.0.0.1:1002".parse().unwrap()),
        State(state.clone()),
        auth_headers("tok_cf2"),
        Path(pid_1_to_2),
        Json(crate::api::diplomacy::CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let unread_offers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        unread_offers, 0,
        "相互停戦承諾時は送信側・受信側双方の ceasefire_offer 通知が既読化されるべきです"
    );
}

#[tokio::test]
async fn cancel_ceasefire_works_enforces_permissions_marks_notification_read_and_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();

    // F1: 1(勢力主), 3(副主), 4(一般メンバー) / F2: 2(勢力主)
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'cf_l1', 'h', 30, 1, ?), (2, 'cf_l2', 'h', 30, 2, ?), (3, 'cf_v1', 'h', 30, 1, ?), (4, 'cf_m1', 'h', 30, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?)), (?, 2, ?, unixepoch(?)), (?, 3, ?, unixepoch(?)), (?, 4, ?, unixepoch(?))",
    )
    .bind(hash_session_token("tok_l1"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_l2"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_v1"))
    .bind(&now)
    .bind(&exp)
    .bind(hash_session_token("tok_m1"))
    .bind(&now)
    .bind(&exp)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '赤国', 1, 1, ?), (2, 1, '青国', 2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 3, 1, ?), (1, 4, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let addr: SocketAddr = "127.0.0.1:1010".parse().unwrap();

    // 1. 勢力1 -> 勢力2 へ停戦提案
    let p_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(p_resp.status(), StatusCode::OK);

    let pid: i64 = sqlx::query_scalar(
        "SELECT id FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 1 AND to_faction_id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 2. 権限・対象境界チェック: 一般メンバー(403) / 宛先勢力(403) / 存在しないID(404)
    let r_member = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_m1"),
        Path(pid),
    )
    .await;
    assert_eq!(r_member.status(), StatusCode::FORBIDDEN);

    let r_target = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l2"),
        Path(pid),
    )
    .await;
    assert_eq!(r_target.status(), StatusCode::FORBIDDEN);

    let r_missing = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Path(999_999),
    )
    .await;
    assert_eq!(r_missing.status(), StatusCode::NOT_FOUND);

    // 3. 副主による取り下げが成功し、DB削除・行動ログ記録・相手通知既読化が行われる
    let r_cancel = cancel_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_v1"),
        Path(pid),
    )
    .await;
    assert_eq!(r_cancel.status(), StatusCode::OK);

    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
            .bind(pid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);

    let unread_offers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 2 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(unread_offers, 0, "取り下げ後に相手側の ceasefire_offer 通知が既読化されるべきです");

    let log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE season_id = 1 AND category = 'diplomacy' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(log_summary.contains("青国") && log_summary.contains("取り下げた"));

    // 4. 取り下げ後に相手が応答しても 404
    let r_respond = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l2"),
        Path(pid),
        Json(crate::api::diplomacy::CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(r_respond.status(), StatusCode::NOT_FOUND);

    // 5. 取り下げ直後の再提案はクールダウンで 429 になり、clear_faction_cooldowns で掃除される
    let r_repropose = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(r_repropose.status(), StatusCode::TOO_MANY_REQUESTS);

    state.clear_faction_cooldowns(1);
    assert!(state.ceasefire_cancel_cooldown.is_empty());

    let r_repropose_after = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_l1"),
        Json(crate::api::diplomacy::CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
    )
    .await;
    assert_eq!(r_repropose_after.status(), StatusCode::OK);
}

#[tokio::test]
async fn alliance_and_campaign_changes_require_active_phase() {
    let (state, addr) = two_leaders().await;
    for phase in [SeasonPhase::Preparation, SeasonPhase::Frozen] {
        *state.phase_override.write() = Some(phase);
        let alliance = change_alliance(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
            Json(AllianceAction::Create { name: "同盟".into(), color_id: 1 }),
        ).await;
        assert_eq!(alliance.status(), StatusCode::FORBIDDEN);
        let campaign = change_campaign(
            ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"), Path(1),
            Json(WarAction::Propose),
        ).await;
        assert_eq!(campaign.status(), StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn get_diplomacy_reads_consistent_snapshot_across_wars_and_truces() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_diplomacy_snap_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let db_path = temp_dir.join("test.db");
    let pool = crate::db::init_db(&db_path).await.unwrap();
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
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'a', 'h', 10, 1, ?), (2, 'b', 'h', 10, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?), (2, 1, 'F2', 2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 並行で (戦争 <-> 停戦) を単一TXで切替えながら get_diplomacy を繰り返し呼び出し、
    // 戦争と停戦が同時出現/同時欠落しない（同一読み取りTXから返る）ことを検証する
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_w = Arc::clone(&stop);
    let pool_w = state.pool.clone();
    let writer = tokio::spawn(async move {
        let mut is_war = true;
        while !stop_w.load(Ordering::Acquire) {
            let mut tx = crate::db::begin_immediate(&pool_w).await.unwrap();
            if is_war {
                sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 10, ?)",
                )
                .bind(Utc::now().to_rfc3339())
                .execute(&mut *tx)
                .await
                .unwrap();
            } else {
                sqlx::query("DELETE FROM diplomacy_truces WHERE season_id = 1")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(
                    "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
                )
                .bind(Utc::now().to_rfc3339())
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
            is_war = !is_war;
            tokio::task::yield_now().await;
        }
    });

    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    for _ in 0..40 {
        state.invalidate_diplomacy_cache();
        let resp = get_diplomacy(ConnectInfo(addr), State(Arc::clone(&state)), HeaderMap::new()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let wars_len = json["wars"].as_array().unwrap().len();
        let truces_len = json["truces"].as_array().unwrap().len();
        assert_eq!(
            wars_len + truces_len,
            1,
            "戦争({})と停戦({})が別時点の読み取りで混在してはいけません",
            wars_len,
            truces_len
        );
    }

    stop.store(true, Ordering::Release);
    writer.await.unwrap();
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn secede_from_faction_rejects_mismatched_confirmation_token_and_preserves_state() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader = insert_test_user(&state.pool, "sec_m_leader", "tok_sm_l").await;
    let member_a = insert_test_user(&state.pool, "sec_m_a", "tok_sm_a").await;
    let member_b = insert_test_user(&state.pool, "sec_m_b", "tok_sm_b").await;
    for uid in [leader, member_a, member_b] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    let addr_l = SocketAddr::from(([127, 0, 0, 11], 12345));
    let addr_a = SocketAddr::from(([127, 0, 0, 12], 12345));
    let addr_b = SocketAddr::from(([127, 0, 0, 13], 12345));
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_sm_l"),
            Json(CreateFactionPayload {
                name: "共通母国".into(),
                color_id: 2,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let sid = state.current_season_id();
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();

    for (addr, tok) in [(addr_a, "tok_sm_a"), (addr_b, "tok_sm_b")] {
        assert_eq!(
            join_faction(ConnectInfo(addr), State(state.clone()), auth_headers(tok), Path(orig_fid))
                .await
                .status(),
            StatusCode::OK
        );
    }

    // 両メンバーとも分離独立可能な自塗りマスを所持させる
    {
        let mut b = state.board.write();
        for (y, uid) in [(11usize, member_a), (12usize, member_b)] {
            let idx_c = b.idx(10, y);
            b.cells[idx_c].faction_id = orig_fid as u16;
            b.cells[idx_c].color_id = 2;
            b.cells[idx_c].layers = 4;
            b.cells[idx_c].set_core(true);
            b.set_painter_in_place(10, y, uid as u32);
            b.mark_chunk_dirty(10, y);
            for x in 11usize..=13 {
                let idx = b.idx(x, y);
                b.cells[idx].faction_id = orig_fid as u16;
                b.cells[idx].color_id = 2;
                b.cells[idx].layers = 3;
                b.set_painter_in_place(x, y, uid as u32);
                b.mark_chunk_dirty(x, y);
            }
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 9, core_count = 3 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    // member_a がプレビューを確認してトークンを取得
    let prev_a = preview_secession(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_sm_a"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_a.status(), StatusCode::OK);
    let prev_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_a.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(prev_a_json["can_secede"], true);
    let token_a = prev_a_json["confirmation_token"].as_str().unwrap().to_string();

    // 同一勢力の別アカウント member_b が member_a の確認トークンで実行 -> 409 で拒否され、AP・領土・外交不変
    let (min_pct, max_pct) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_b = state.board.read().preview_secession(orig_fid as u16, member_b as u32, min_pct, max_pct);
    let other_sess_token = crate::api::secession::secession_confirmation_token("tok_sm_b_old", sid, member_b, orig_fid, min_pct, max_pct, prev_b.estimated_min_secede_cells, prev_b.estimated_max_secede_cells);
    for bad_token in [None, Some(token_a.clone()), Some(other_sess_token)] {
        let resp = secede_from_faction(
            ConnectInfo(addr_b),
            State(state.clone()),
            auth_headers("tok_sm_b"),
            Path(orig_fid),
            Json(SecedePayload {
                name: "誤独立国".into(),
                color_id: 18,
                expected_ap_cost: Some(100),
                confirmation_token: bad_token,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let unchanged: (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(member_b)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(unchanged, (orig_fid, 500));
        let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(wars_cnt, 0);
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 12)].faction_id, orig_fid as u16);
    }

    // 確認した本人 member_a の同一セッションなら通常どおり成立する
    let ok_resp = secede_from_faction(
        ConnectInfo(addr_a),
        State(state.clone()),
        auth_headers("tok_sm_a"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "正規独立国".into(),
            color_id: 18,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_a),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn freeze_during_write_lock_wait_rejects_dissolve_secession_settings_and_diplomacy() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader_a = insert_test_user(&state.pool, "frz_la", "tok_frz_la").await;
    let rebel_a = insert_test_user(&state.pool, "frz_ra", "tok_frz_ra").await;
    let leader_b = insert_test_user(&state.pool, "frz_lb", "tok_frz_lb").await;
    for uid in [leader_a, rebel_a, leader_b] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let addr_la: SocketAddr = "198.51.100.41:12345".parse().unwrap();
    let addr_ra: SocketAddr = "198.51.100.42:12345".parse().unwrap();
    let addr_lb: SocketAddr = "198.51.100.43:12345".parse().unwrap();

    assert_eq!(
        create_faction(
            ConnectInfo(addr_la),
            State(state.clone()),
            auth_headers("tok_frz_la"),
            Json(CreateFactionPayload { name: "凍結検証A".into(), color_id: 2, x: Some(10), y: Some(10), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        create_faction(
            ConnectInfo(addr_lb),
            State(state.clone()),
            auth_headers("tok_frz_lb"),
            Json(CreateFactionPayload { name: "凍結検証B".into(), color_id: 3, x: Some(30), y: Some(30), expected_ap_cost: None }),
        ).await.status(),
        StatusCode::CREATED
    );
    let sid = state.current_season_id();
    let fid_a: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_a).fetch_one(&state.pool).await.unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader_b).fetch_one(&state.pool).await.unwrap();
    assert_eq!(
        join_faction(ConnectInfo(addr_ra), State(state.clone()), auth_headers("tok_frz_ra"), Path(fid_a))
            .await.status(),
        StatusCode::OK
    );

    // rebel_a に分離独立可能な自塗りマスを付与し、A-B 間に戦争を設定
    {
        let mut b = state.board.write();
        let idx_c = b.idx(11, 10);
        b.cells[idx_c].faction_id = fid_a as u16;
        b.cells[idx_c].color_id = 2;
        b.cells[idx_c].layers = 4;
        b.cells[idx_c].set_core(true);
        b.set_painter_in_place(11, 10, rebel_a as u32);
        b.mark_chunk_dirty(11, 10);
        for x in 12usize..=14 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = fid_a as u16;
            b.cells[idx].color_id = 2;
            b.cells[idx].layers = 3;
            b.set_painter_in_place(x, 10, rebel_a as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 5, core_count = 2 WHERE id = ?")
        .bind(fid_a).execute(&state.pool).await.unwrap();
    let (fa, fb) = if fid_a < fid_b { (fid_a, fid_b) } else { (fid_b, fid_a) };
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (?, ?, ?, ?, ?)")
        .bind(sid).bind(fa).bind(fb).bind(fid_a).bind(crate::db::now_rfc3339())
        .execute(&state.pool).await.unwrap();

    // 事前セットアップのログ件数を基準にする
    let base_logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool).await.unwrap();

    // 1) 外交（停戦提案）: 書き込みロック待機中に凍結 -> 403 で拒否、提案・ログ不変
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            propose_ceasefire(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Json(CeasefireProposePayload { target_faction_id: fid_b, terms: Vec::new(), counter_proposal_id: None }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let props: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?")
            .bind(sid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(props, 0);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 2) 勢力設定（代表色変更）: 書き込みロック待機中に凍結 -> 403 で拒否、色・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            update_faction_settings(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Path(fid_a),
                Json(FactionSettingsPayload { color_id: Some(9), ..Default::default() }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let cid: i64 = sqlx::query_scalar("SELECT color_id FROM factions WHERE id = ?")
            .bind(fid_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!(cid, 2);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 3) 分離独立: 書き込みロック待機中に凍結 -> 403 で拒否、AP・盤面・外交・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let (min_pct_frz, max_pct_frz) = {
        let rules = state.current_game_rules();
        (rules.secession_territory_min_pct, rules.secession_territory_max_pct)
    };
    let prev_ra = state.board.read().preview_secession(fid_a as u16, rebel_a as u32, min_pct_frz, max_pct_frz);
    let confirm_ra = crate::api::secession::secession_confirmation_token("tok_frz_ra", sid, rebel_a, fid_a, min_pct_frz, max_pct_frz, prev_ra.estimated_min_secede_cells, prev_ra.estimated_max_secede_cells);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = confirm_ra.clone();
        let h = tokio::spawn(async move {
            secede_from_faction(
                ConnectInfo(addr_ra),
                State(st),
                auth_headers("tok_frz_ra"),
                Path(fid_a),
                Json(SecedePayload {
                    name: "凍結後独立".into(),
                    color_id: 15,
                    expected_ap_cost: Some(100),
                    confirmation_token: Some(tok),
                }),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let (ufid, uap): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!((ufid, uap), (fid_a, 500));
        let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(wars, 1);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }

    // 4) 勢力解散: 書き込みロック待機中に凍結 -> 403 で拒否、勢力・盤面・ログ不変
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let h = tokio::spawn(async move {
            dissolve_faction(
                ConnectInfo(addr_la),
                State(st),
                auth_headers("tok_frz_la"),
                Path(fid_a),
            ).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::FORBIDDEN);
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions WHERE id = ?")
            .bind(fid_a).fetch_one(&state.pool).await.unwrap();
        assert_eq!(exists, 1);
        let idx = state.board.read().idx(10, 10);
        assert_eq!(state.board.read().cells[idx].faction_id, fid_a as u16);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(logs, base_logs);
    }
}

#[tokio::test]
async fn secession_rejects_pct_rule_change_and_legacy_token() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.secession_min_cluster = 1;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
        rules.secession_territory_min_pct = 75;
        rules.secession_territory_max_pct = 75;
    }

    let sid = state.current_season_id();
    let leader = insert_test_user(&state.pool, "pct_leader", "tok_pct_l").await;
    let rebel = insert_test_user(&state.pool, "pct_rebel", "tok_pct_r").await;
    for uid in [leader, rebel] {
        sqlx::query("UPDATE users SET ap = 500 WHERE id = ?")
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let addr_l: SocketAddr = "127.0.0.1:41900".parse().unwrap();
    let addr: SocketAddr = "127.0.0.1:41901".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr_l),
            State(state.clone()),
            auth_headers("tok_pct_l"),
            Json(CreateFactionPayload {
                name: "元勢力PCT".into(),
                color_id: 3,
                x: Some(10),
                y: Some(10),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let orig_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
        .bind(leader)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        join_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_pct_r"), Path(orig_fid))
            .await
            .status(),
        StatusCode::OK
    );

    // 元勢力の中核 (leader が塗った 2 マス) + rebel が塗った 8 マス
    {
        let mut b = state.board.write();
        for x in 10usize..12 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 3;
            b.cells[idx].layers = 1;
            b.cells[idx].set_core(true);
            b.set_painter_in_place(x, 10, leader as u32);
            b.mark_chunk_dirty(x, 10);
        }
        for x in 12usize..20 {
            let idx = b.idx(x, 10);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 3;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, 10, rebel as u32);
            b.mark_chunk_dirty(x, 10);
        }
    }
    state.flush_dirty_chunks().await.unwrap();
    sqlx::query("UPDATE factions SET territory_count = 10, core_count = 2 WHERE id = ?")
        .bind(orig_fid)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1) 75% 固定の状態でプレビュー取得
    let prev_75 = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_75.status(), StatusCode::OK);
    let prev_75_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_75.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(prev_75_json["can_secede"], true);
    assert_eq!(prev_75_json["secession_min_pct"], 75);
    assert_eq!(prev_75_json["secession_max_pct"], 75);
    let token_75 = prev_75_json["confirmation_token"].as_str().unwrap().to_string();

    // 旧形式の確認トークン（持ち出し率を含まない v1 形式）は 409 で拒否される
    let legacy_token = crate::api::hash_session_token(&format!(
        "secede:tok_pct_r:{sid}:{rebel}:{orig_fid}"
    ));
    let legacy_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "旧トークン独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(legacy_token),
        }),
    )
    .await;
    assert_eq!(legacy_resp.status(), StatusCode::CONFLICT);

    // 2) AP消費は 100 のまま、持ち出し率だけ 75% 固定 -> 25% 固定へ変更
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 25;
        rules.secession_territory_max_pct = 25;
    }

    // 通知遅延などで 75% 見積もり時のトークンのまま確定送信 -> 409 で拒否され、AP・領土・塗り記録・戦争状態は不変
    let stale_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "遅延独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_75.clone()),
        }),
    )
    .await;
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);

    let (ufid, uap): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
        .bind(rebel)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!((ufid, uap), (orig_fid, 500));
    let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
        .bind(sid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars_cnt, 0);
    {
        let b = state.board.read();
        for x in 12..20 {
            let idx = b.idx(x, 10);
            assert_eq!(b.cells[idx].faction_id, orig_fid as u16);
            assert_eq!(b.cell_painters[idx], rebel as u32);
        }
    }

    // 3) 書き込み TX 待機中に 25% -> 50% へ変更された場合も確定直前に 409 で拒否され状態不変
    let prev_25 = preview_secession(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
    )
    .await;
    assert_eq!(prev_25.status(), StatusCode::OK);
    let prev_25_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(prev_25.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    let token_25 = prev_25_json["confirmation_token"].as_str().unwrap().to_string();
    assert_ne!(token_25, token_75);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = token_25.clone();
        let h = tokio::spawn(async move {
            secede_from_faction(
                ConnectInfo(addr),
                State(st),
                auth_headers("tok_pct_r"),
                Path(orig_fid),
                Json(SecedePayload {
                    name: "競合独立".into(),
                    color_id: 19,
                    expected_ap_cost: Some(100),
                    confirmation_token: Some(tok),
                }),
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        {
            let mut rules = state.game_rules.write();
            rules.secession_territory_min_pct = 50;
            rules.secession_territory_max_pct = 50;
        }
        drop(hold_tx);
        assert_eq!(h.await.unwrap().status(), StatusCode::CONFLICT);
        let (ufid2, uap2): (i64, i64) = sqlx::query_as("SELECT faction_id, ap FROM users WHERE id = ?")
            .bind(rebel)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!((ufid2, uap2), (orig_fid, 500));
        let wars_cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(sid)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(wars_cnt2, 0);
        let b = state.board.read();
        for x in 12..20 {
            let idx = b.idx(x, 10);
            assert_eq!(b.cells[idx].faction_id, orig_fid as u16);
            assert_eq!(b.cell_painters[idx], rebel as u32);
        }
    }

    // 4) 25% 固定に戻して再確認済みトークンで確定すれば 25% (8マス中2マス) で成立する
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 25;
        rules.secession_territory_max_pct = 25;
    }
    let ok_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pct_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "正規25独立".into(),
            color_id: 19,
            expected_ap_cost: Some(100),
            confirmation_token: Some(token_25),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
    let ok_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(ok_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(ok_json["seceded_cells"], 2);
}

#[tokio::test]
async fn get_diplomacy_auth_reads_alliances_and_invites_from_same_snapshot_ignoring_stale_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u_a = insert_test_user(&state.pool, "u_dip_a", "tok_dip_a").await;
    let _u_b = insert_test_user(&state.pool, "u_dip_b", "tok_dip_b").await;
    let addr: SocketAddr = "127.0.0.1:12347".parse().unwrap();

    for (tok, name, cid) in [("tok_dip_a", "同盟国A", 1), ("tok_dip_b", "招待国B", 2)] {
        assert_eq!(
            create_faction(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(tok),
                Json(CreateFactionPayload {
                    name: name.into(),
                    color_id: cid,
                    x: Some(99),
                    y: Some(cid),
                    expected_ap_cost: None,
                }),
            )
            .await
            .status(),
            StatusCode::CREATED
        );
    }
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '同盟国A'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let fid_b: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '招待国B'")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 同盟を作成し、Bへ招待を送った時点の公開外交を共有キャッシュへ載せる
    let alliance_id: i64 = sqlx::query_scalar(
        "INSERT INTO alliances (season_id, name, color_id) VALUES (1, '北方同盟', 1) RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_invites (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 匿名リクエストで承認前の共有キャッシュをウォーム化する
    let warm = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(warm.status(), StatusCode::OK);
    assert!(state
        .read_diplomacy_cache(1, std::time::Duration::from_secs(60))
        .is_ok());

    // キャッシュ無効化前にDB上で招待が承認された状態（同盟加入済み・招待なし）を作る
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliance_invites WHERE season_id = 1 AND alliance_id = ? AND faction_id = ?")
        .bind(alliance_id)
        .bind(fid_b)
        .execute(&state.pool)
        .await
        .unwrap();

    // 認証済みユーザー(B)の応答は、古い共有キャッシュ(未加入)とDB(招待なし)を混在させず、
    // 同一読み取りTXから「加入済み かつ 招待なし」を一貫して返す
    let resp_b = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_dip_b")).await;
    assert_eq!(resp_b.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp_b.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["alliance_invites"].as_array().unwrap().len(), 0);
    let members = json["alliances"][0]["members"].as_array().unwrap();
    assert!(
        members.iter().any(|m| m.as_i64() == Some(fid_b)),
        "認証済み応答は同盟メンバーと本人招待を同一時点に揃えるべきです"
    );
}

#[tokio::test]
async fn get_diplomacy_preserves_503_on_session_lookup_error_with_and_without_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12348".parse().unwrap();

    // sessions テーブルを一時リネームし、TX開始は成功するがセッション照会だけDB障害になる状態を作る
    sqlx::query("ALTER TABLE sessions RENAME TO sessions_disabled_for_test")
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. キャッシュなし（コールド）でのセッション照会失敗 -> 503 を維持
    let cold_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_any")).await;
    assert_eq!(cold_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 2. 匿名リクエストで共有キャッシュをウォーム化した後、キャッシュありでのセッション照会失敗 -> 503 を維持
    let warm_resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(warm_resp.status(), StatusCode::OK);
    assert!(state
        .read_diplomacy_cache(1, std::time::Duration::from_secs(60))
        .is_ok());

    let hot_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_any")).await;
    assert_eq!(hot_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 3. TX開始自体の失敗（プールクローズ）は 500 を返す
    state.invalidate_diplomacy_cache();
    state.pool.close().await;
    let tx_err_resp =
        get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
    assert_eq!(tx_err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn get_diplomacy_auth_aligns_season_with_session_snapshot_across_season_rollover() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let _u_a = insert_test_user(&state.pool, "u_roll_a", "tok_roll_a").await;
    let addr: SocketAddr = "127.0.0.1:12349".parse().unwrap();
    assert_eq!(
        create_faction(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_roll_a"),
            Json(CreateFactionPayload {
                name: "旧シーズン国".into(),
                color_id: 1,
                x: Some(99),
                y: Some(1),
                expected_ap_cost: None,
            }),
        )
        .await
        .status(),
        StatusCode::CREATED
    );
    let fid_a: i64 = sqlx::query_scalar("SELECT id FROM factions WHERE name = '旧シーズン国'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let alliance_id: i64 = sqlx::query_scalar(
        "INSERT INTO alliances (season_id, name, color_id) VALUES (1, '旧同盟', 1) RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, ?, ?)")
        .bind(alliance_id)
        .bind(fid_a)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. season_lifecycle_lock.write（シーズン切替）の進行中に認証済み get_diplomacy が到着した場合、
    //    切替完了まで待機し、切替後の新シーズン(2)で旧本人情報を混ぜずに一貫した匿名応答を返す
    let write_guard = state.season_lifecycle_lock.write().await;
    let dip_fut = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_roll_a"));
    tokio::pin!(dip_fut);
    assert!(futures_util::poll!(&mut dip_fut).is_pending());

    // シーズン2へ切替（旧セッション削除＋season_id=2）
    sqlx::query("DELETE FROM sessions").execute(&state.pool).await.unwrap();
    state.season_id.store(2, std::sync::atomic::Ordering::Release);
    drop(write_guard);

    let resp = dip_fut.await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["viewer_user_id"].is_null(),
        "シーズン切替後は旧本人情報と新シーズン空一覧を混在させてはいけない"
    );
    assert_eq!(json["viewer_faction_id"], 0);
    assert_eq!(json["alliances"].as_array().unwrap().len(), 0);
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

#[tokio::test]
async fn alliance_requests_follow_current_leader_and_allow_reapplication() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let run = |t, a| alliance_op(&state, addr, &generation, t, a);
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    let history = || crate::db::list_user_notifications(&state.pool, 1, 1, 50);
    assert!(history().await.unwrap().0.iter().any(|n| n.title == "同盟加盟申請"));
    sqlx::query("UPDATE users SET faction_id=3 WHERE id=1").execute(&state.pool).await.unwrap();
    assert!(!history().await.unwrap().0.iter().any(|n| n.title == "同盟加盟申請"));
    sqlx::query("UPDATE users SET faction_id=1 WHERE id=1").execute(&state.pool).await.unwrap();
    assert_eq!(run("tok_x", Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::CONFLICT);
    assert_eq!(run("tok_z", Review { request_id: 1, approve: true }).await.status(), StatusCode::FORBIDDEN);
    for (headers, count) in [(auth_headers("tok_z"), 0), (HeaderMap::new(), 0),
                             (auth_headers("tok_x"), 1), (auth_headers("tok_y"), 1)] {
        let response = get_diplomacy(ConnectInfo(addr), State(state.clone()), headers).await;
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let data: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(data["alliance_requests"].as_array().unwrap().len(), count);
        if count == 1 { assert_eq!(data["alliance_generation"], generation); }
    }
    assert_eq!(run("tok_x", Transfer { alliance_id: 1, faction_id: 3 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", Review { request_id: 1, approve: true }).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(run("tok_z", Review { request_id: 1, approve: false }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Withdraw { request_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(pending_alliance_count(&state).await, 0);
    assert_eq!(run("tok_z", Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::CONFLICT);
    assert_eq!(pending_alliance_count(&state).await, 0);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_notifications WHERE title LIKE '同盟加盟申請%'")
        .fetch_one(&state.pool).await.unwrap(), 4);
}

#[tokio::test]
async fn alliance_approval_rechecks_generation_role_war_and_cooldown() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let run = |t, a| alliance_op(&state, addr, &generation, t, a);
    let approve = || run("tok_x", Review { request_id: 1, approve: true });
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    for (setup, undo, status) in [
        ("UPDATE factions SET leader_user_id=3 WHERE id=1", "UPDATE factions SET leader_user_id=1 WHERE id=1", StatusCode::FORBIDDEN),
        ("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')", "DELETE FROM diplomacy_wars", StatusCode::CONFLICT),
        ("INSERT INTO alliance_cooldowns VALUES(1,2,3)", "DELETE FROM alliance_cooldowns", StatusCode::CONFLICT),
    ] {
        sqlx::query(setup).execute(&state.pool).await.unwrap();
        assert_eq!(approve().await.status(), status);
        assert_eq!(pending_alliance_count(&state).await, 1);
        sqlx::query(undo).execute(&state.pool).await.unwrap();
    }
    state.map_generation.fetch_add(1, Ordering::SeqCst);
    assert_eq!(approve().await.status(), StatusCode::CONFLICT);
    assert_eq!(pending_alliance_count(&state).await, 1);
}

#[tokio::test]
async fn alliance_approval_and_withdrawal_are_serialized_in_both_orders() {
    use AllianceAction::*;
    for approve_first in [true, false] {
        let (state, addr, generation) = alliance_fixture().await;
        let run = |t, a| alliance_op(&state, addr, &generation, t, a);
        assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
        let guard = state.action_mutex.lock().await;
        let approve = run("tok_x", Review { request_id: 1, approve: true });
        let withdraw = run("tok_y", Withdraw { request_id: 1 });
        let (first, second) = if approve_first { (approve, withdraw) } else { (withdraw, approve) };
        tokio::pin!(first, second);
        // 取得待ちを順に確認してから解放し、FIFO の順序を固定する。
        for mut operation in [first.as_mut(), second.as_mut()] {
            tokio::select! {
                biased;
                _ = state.action_mutex.wait_for_lock_attempt() => {}
                _ = &mut operation => panic!("排他前に操作が終了"),
            }
        }
        drop(guard);
        let (winner, loser) = tokio::join!(first, second);
        assert_eq!(winner.status(), StatusCode::OK);
        assert_eq!(loser.status(), StatusCode::CONFLICT);
        assert_eq!(pending_alliance_count(&state).await, 0);
        assert_eq!(sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM alliance_members WHERE faction_id=2)")
            .fetch_one(&state.pool).await.unwrap(), approve_first);
    }
}

#[tokio::test]
async fn alliance_requests_do_not_reserve_last_seat() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let run = |t, a| alliance_op(&state, addr, &generation, t, a);
    state.game_rules.write().alliance_max_members = 2;
    for token in ["tok_y", "tok_z"] {
        assert_eq!(run(token, Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    }
    assert_eq!(run("tok_x", Review { request_id: 2, approve: true }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", Review { request_id: 1, approve: true }).await.status(), StatusCode::CONFLICT);
    assert_eq!(pending_alliance_count(&state).await, 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT faction_id FROM alliance_requests").fetch_one(&state.pool).await.unwrap(), 2);
}

#[tokio::test]
async fn alliance_creation_or_accepting_another_invite_clears_pending_items() {
    use AllianceAction::*;
    for create in [true, false] {
        let (state, addr, generation) = alliance_fixture().await;
        let run = |t, a| alliance_op(&state, addr, &generation, t, a);
        assert_eq!(run("tok_z", Create { name: "別".into(), color_id: 2 }).await.status(), StatusCode::OK);
        assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
        assert_eq!(run("tok_y", Apply { alliance_id: 2 }).await.status(), StatusCode::CONFLICT);
        assert_eq!(run("tok_z", Invite { alliance_id: 2, faction_id: 2 }).await.status(), StatusCode::OK);
        let action = if create { Create { name: "新".into(), color_id: 3 } } else { Respond { invite_id: 1, accept: true } };
        assert_eq!(run("tok_y", action).await.status(), StatusCode::OK);
        assert_eq!(pending_alliance_count(&state).await, 0);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_invites").fetch_one(&state.pool).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn alliance_request_limit_and_disband_cleanup() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let run = |t, a| alliance_op(&state, addr, &generation, t, a);
    for id in 3..13 {
        sqlx::query("INSERT INTO alliance_requests(season_id,alliance_id,faction_id) VALUES(1,1,?)")
            .bind(id).execute(&state.pool).await.unwrap();
    }
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(pending_alliance_count(&state).await, 10);
    sqlx::query("DELETE FROM factions WHERE id=3").execute(&state.pool).await.unwrap();
    assert_eq!(pending_alliance_count(&state).await, 9);
    assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", Disband { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(pending_alliance_count(&state).await, 0);
}

#[tokio::test]
async fn alliance_request_logs_are_visible_only_to_both_factions() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let run = |t, a| alliance_op(&state, addr, &generation, t, a);
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    for (actor, action) in [
        ("tok_y", Apply { alliance_id: 1 }),
        ("tok_y", Withdraw { request_id: 1 }),
        ("tok_y", Apply { alliance_id: 1 }),
        ("tok_x", Review { request_id: 2, approve: false }),
    ] {
        assert_eq!(run(actor, action).await.status(), StatusCode::OK);
    }
    let parties: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_id,target_faction_id FROM player_logs WHERE category='diplomacy' AND visibility=? ORDER BY id")
        .bind(LOG_VISIBILITY_DIPLOMACY_PARTIES).fetch_all(&state.pool).await.unwrap();
    assert_eq!(parties, [(2, 1), (2, 1), (2, 1), (1, 2)]);
    for (headers, count) in [(auth_headers("tok_x"), 4), (auth_headers("tok_y"), 4),
                             (auth_headers("tok_z"), 0), (HeaderMap::new(), 0), (auth_headers("tok_z"), 0)] {
        if headers.is_empty() {
            // 同盟内の第三勢力と、脱退後の同じ勢力の両方で非表示を確認する。
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=3").execute(&state.pool).await.unwrap();
        }
        let response = get_player_logs(ConnectInfo(addr), State(state.clone()), headers,
            axum::extract::Query(LogsQuery {
                category: Some("diplomacy".into()), limit: Some(50), before_id: None,
                after_id: None, scope: None, faction_id: None, q: None, order: None,
            })).await;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let data: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["logs"].as_array().unwrap().len(), count);
    }
}

#[tokio::test]
async fn secession_rejects_stale_estimated_range_and_allows_unrelated_board_change() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:1234".parse().unwrap();
    let sid = state.current_season_id();
    let now = crate::db::now_rfc3339();
    {
        let mut rules = state.game_rules.write();
        rules.secession_territory_min_pct = 50;
        rules.secession_territory_max_pct = 50;
        rules.secession_min_cluster = 0;
        rules.secession_min_ticks = 0;
        rules.secession_ap_cost = 100;
    }

    let leader = insert_test_user(&state.pool, "sec_rng_l", "tok_rng_l").await;
    let rebel = insert_test_user(&state.pool, "sec_rng_r", "tok_rng_r").await;
    sqlx::query("UPDATE users SET ap=500 WHERE id IN (?,?)")
        .bind(leader)
        .bind(rebel)
        .execute(&state.pool)
        .await
        .unwrap();
    let orig_fid: i64 = sqlx::query_scalar(
        "INSERT INTO factions(season_id,name,color_id,leader_user_id,initial_core_used,created_at) VALUES(1,'元国',1,?,0,?) RETURNING id",
    )
    .bind(leader)
    .bind(&now)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id=? WHERE id IN (?,?)")
        .bind(orig_fid)
        .bind(leader)
        .bind(rebel)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members(user_id,faction_id,joined_tick,joined_at) VALUES(?,?,0,?)")
        .bind(rebel)
        .bind(orig_fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 元勢力に残す中核(leader塗り) + rebel塗りの非中核200マス
    {
        let mut b = state.board.write();
        let idx0 = b.idx(0, 0);
        b.cells[idx0].faction_id = orig_fid as u16;
        b.cells[idx0].color_id = 1;
        b.cells[idx0].layers = 1;
        b.cells[idx0].set_core(true);
        b.set_painter_in_place(0, 0, leader as u32);
        b.mark_chunk_dirty(0, 0);
        for i in 0..200usize {
            let x = 2 + (i % 20);
            let y = 2 + (i / 20);
            let idx = b.idx(x, y);
            b.cells[idx].faction_id = orig_fid as u16;
            b.cells[idx].color_id = 1;
            b.cells[idx].layers = 1;
            b.set_painter_in_place(x, y, rebel as u32);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();

    let prev1_resp = preview_secession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_rng_r"), Path(orig_fid)).await;
    assert_eq!(prev1_resp.status(), StatusCode::OK);
    let prev1_bytes = axum::body::to_bytes(prev1_resp.into_body(), usize::MAX).await.unwrap();
    let prev1: serde_json::Value = serde_json::from_slice(&prev1_bytes).unwrap();
    assert_eq!(prev1["estimated_min_secede_cells"], 100);
    assert_eq!(prev1["estimated_max_secede_cells"], 100);
    let tok1 = prev1["confirmation_token"].as_str().unwrap().to_string();

    // 表示範囲に影響しない別マスの変更は旧トークンのまま一致する
    {
        let mut b = state.board.write();
        let idx = b.idx(60, 60);
        b.cells[idx].faction_id = orig_fid as u16;
        b.cells[idx].color_id = 1;
        b.cells[idx].layers = 1;
        b.set_painter_in_place(60, 60, leader as u32);
        b.mark_chunk_dirty(60, 60);
    }
    state.flush_dirty_chunks().await.unwrap();
    let prev_unrelated = state.board.read().preview_secession(orig_fid as u16, rebel as u32, 50, 50);
    assert_eq!(prev_unrelated.estimated_min_secede_cells, 100);
    assert_eq!(prev_unrelated.estimated_max_secede_cells, 100);

    // rebel の非中核候補を 200 -> 100 へ減らす（独立資格は維持）
    {
        let mut b = state.board.write();
        for i in 100..200usize {
            let x = 2 + (i % 20);
            let y = 2 + (i / 20);
            b.set_painter_in_place(x, y, leader as u32);
            b.mark_chunk_dirty(x, y);
        }
    }
    state.flush_dirty_chunks().await.unwrap();

    let stale_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rng_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "範囲変更独立".into(),
            color_id: 9,
            expected_ap_cost: Some(100),
            confirmation_token: Some(tok1),
        }),
    )
    .await;
    assert_eq!(stale_resp.status(), StatusCode::CONFLICT);
    let (ap_after_stale, fid_after_stale): (i64, i64) =
        sqlx::query_as("SELECT ap, faction_id FROM users WHERE id=?")
            .bind(rebel)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ap_after_stale, 500);
    assert_eq!(fid_after_stale, orig_fid);
    let wars_after_stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=?")
        .bind(sid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars_after_stale, 0);

    // 再確認トークンでは成立する
    let prev2_resp = preview_secession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_rng_r"), Path(orig_fid)).await;
    assert_eq!(prev2_resp.status(), StatusCode::OK);
    let prev2_bytes = axum::body::to_bytes(prev2_resp.into_body(), usize::MAX).await.unwrap();
    let prev2: serde_json::Value = serde_json::from_slice(&prev2_bytes).unwrap();
    assert_eq!(prev2["estimated_min_secede_cells"], 50);
    assert_eq!(prev2["estimated_max_secede_cells"], 50);
    let tok2 = prev2["confirmation_token"].as_str().unwrap().to_string();

    let ok_resp = secede_from_faction(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rng_r"),
        Path(orig_fid),
        Json(SecedePayload {
            name: "範囲変更独立".into(),
            color_id: 9,
            expected_ap_cost: Some(100),
            confirmation_token: Some(tok2),
        }),
    )
    .await;
    assert_eq!(ok_resp.status(), StatusCode::CREATED);
}

/// 課題5: 個別停戦の承認・拒否で通知履歴が提案削除・既読更新・発効予約・ログと同一TXで保存され、
/// 履歴保存エラー時は提案・既読・発効予約が変わらず、正常時は履歴で確認できることを検証。
#[tokio::test]
async fn respond_ceasefire_persists_notifications_atomically_and_rolls_back_on_error() {
    let (state, addr) = two_leaders().await;
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    assert_eq!(
        propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_x"),
            Json(CeasefireProposePayload { target_faction_id: 2, terms: Vec::new(), counter_proposal_id: None }),
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 履歴保存をトリガで意図的に失敗させ、承認がロールバックされることを確認
    sqlx::query(
        "CREATE TRIGGER fail_notif_insert BEFORE INSERT ON user_notifications
         BEGIN SELECT RAISE(ABORT, 'simulated notification failure'); END",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let failed = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_y"),
        Path(1),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // 提案・発効予約・通知がすべて元のまま
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceasefire_proposals WHERE id=1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ceasefire_schedules")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM user_notifications WHERE title='停戦予定'"
        )
        .fetch_one(&state.pool)
        .await
        .unwrap(),
        0
    );

    // トリガ解除後は正常に確定し、承認者(2)は既読・提案者(1)は未読で履歴に残る
    sqlx::query("DROP TRIGGER fail_notif_insert")
        .execute(&state.pool)
        .await
        .unwrap();
    let ok = respond_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_y"),
        Path(1),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, is_read FROM user_notifications WHERE title='停戦予定' ORDER BY user_id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows, vec![(1, 0), (2, 1)]);
}

/// 課題2: 戦役への任意参戦で確認した相手集合が変わっていた場合は 409 で拒否し、
/// 交戦・待機・参加フラグを変更しないことを検証。
#[tokio::test]
async fn change_campaign_join_rejects_stale_expected_opponents() {
    let (state, addr, _) = alliance_fixture().await;
    let war = {
        let mut db = state.pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(2,1,'DEF',2)")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(4,1,'F4',4,4,'2026')")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,2,2),(1,2,4)")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO diplomacy_truces VALUES(1,3,4,5,'2026')")
            .execute(&mut *db).await.unwrap();
        crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap()
    };
    // 確認時は immediate=[2], waiting=[4] だったが、送信前に停戦が満了して immediate=[2,4], waiting=[] に変化
    sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=3 AND faction_b=4")
        .execute(&state.pool).await.unwrap();
    let stale_res = change_campaign(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_z"),
        Path(war),
        Json(WarAction::Join {
            expected_immediate: Some(vec![2]),
            expected_waiting: Some(vec![4]),
        }),
    )
    .await;
    assert_eq!(stale_res.status(), StatusCode::CONFLICT);
    let joined: i64 = sqlx::query_scalar(
        "SELECT joined FROM war_members WHERE war_id=? AND fid=3",
    )
    .bind(war)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(joined, 0);

    // 対照: 最新状態 (immediate=[2,4], waiting=[]) で確認し直せば成功する
    let ok_res = change_campaign(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_z"),
        Path(war),
        Json(WarAction::Join {
            expected_immediate: Some(vec![2, 4]),
            expected_waiting: Some(vec![]),
        }),
    )
    .await;
    assert_eq!(ok_res.status(), StatusCode::OK);
}

#[tokio::test]
async fn protectorate_propose_respond_alliance_exclusion_limit_and_independence_war() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4201".parse().unwrap();
    let now = crate::db::now_rfc3339();
    {
        let mut r = state.game_rules.write();
        r.protectorate_max_subjects = 1;
        r.protectorate_rejoin_cooldown_ticks = 0;
    }

    let u1 = insert_test_user(&state.pool, "p_suz", "tok_suz").await;
    let u2 = insert_test_user(&state.pool, "p_sub1", "tok_sub1").await;
    let u3 = insert_test_user(&state.pool, "p_sub2", "tok_sub2").await;
    for (fid, name, color, uid) in [(1, "宗主A", 1, u1), (2, "保護B", 2, u2), (3, "第三C", 3, u3)] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 盤面上で 1 が 2・3 と隣接するように配置する
    {
        let mut board = state.board.write();
        for (x, y, fid) in [(10usize, 10usize, 1u16), (11, 10, 2), (10, 11, 3)] {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(true);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 保護国側(B)から宗主国(A)へ保護を要請 → 宗主国(A)が承諾して成立
    let req_resp = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_sub1"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 1,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(req_resp.status(), StatusCode::OK);

    let prop_id: i64 = sqlx::query_scalar("SELECT id FROM protectorate_proposals WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();

    // 送信側(B)は自分で承諾できない
    let self_accept = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_sub1"),
        Json(ProtectorateAction::Respond {
            proposal_id: prop_id,
            accept: true,
        }),
    )
    .await;
    assert_eq!(self_accept.status(), StatusCode::FORBIDDEN);

    // 受信側(A)が承諾して成立
    let acc_resp = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_suz"),
        Json(ProtectorateAction::Respond {
            proposal_id: prop_id,
            accept: true,
        }),
    )
    .await;
    assert_eq!(acc_resp.status(), StatusCode::OK);

    // 2. 保護国上限(1)に達しているため、宗主国(A)から第三国(C)への提案は拒否される
    let over_limit = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_suz"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 3,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(over_limit.status(), StatusCode::CONFLICT);

    // 3. 保護国(B)は同盟を設立できない（同盟排他）
    let prot_create_alliance = change_alliance(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_sub1"),
        Json(AllianceAction::Create {
            name: "禁止同盟".into(),
            color_id: 5,
        }),
    )
    .await;
    assert_eq!(prot_create_alliance.status(), StatusCode::CONFLICT);

    // 宗主国(A)は同盟を設立できる
    let suz_create_alliance = change_alliance(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_suz"),
        Json(AllianceAction::Create {
            name: "宗主同盟".into(),
            color_id: 5,
        }),
    )
    .await;
    assert_eq!(suz_create_alliance.status(), StatusCode::OK);

    // 4. 多段保護禁止: 宗主国(A)が第三国(C)の保護国になろうとしても拒否される
    let multi_tier = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_sub2"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 1,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(multi_tier.status(), StatusCode::CONFLICT);

    // 5. GET /api/diplomacy に保護国情報が返る
    let dip_resp = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_suz")).await;
    assert_eq!(dip_resp.status(), StatusCode::OK);
    let dip_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(dip_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(dip_json["protectorates"].as_array().unwrap().len(), 1);
    let rel_id = dip_json["protectorates"][0]["id"].as_i64().unwrap();
    assert_eq!(dip_json["protectorates"][0]["suzerain_faction_id"], 1);
    assert_eq!(dip_json["protectorates"][0]["protectorate_faction_id"], 2);
    assert_eq!(dip_json["protectorate_max_subjects"], 1);
    assert_eq!(dip_json["protectorate_point_tribute_pct"], 50);

    // 6. 保護国(B)側からの解除 → 宗主国(A)への独立戦争が自動開戦
    let indep_resp = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_sub1"),
        Json(ProtectorateAction::Release {
            target_faction_id: 1,
            protectorate_id: rel_id,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(indep_resp.status(), StatusCode::OK);

    let prot_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorates WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(prot_left, 0);

    let war_att: Option<i64> = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_att, Some(2));
}

#[tokio::test]
async fn protectorate_defense_auto_joins_suzerain_and_allows_suzerain_ally_optional_join() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4202".parse().unwrap();
    let now = crate::db::now_rfc3339();

    // 勢力1(宗主), 勢力2(保護国), 勢力3(宗主の同盟国), 勢力4(攻撃国)
    let u1 = insert_test_user(&state.pool, "pd_suz", "tok_pd_suz").await;
    let u2 = insert_test_user(&state.pool, "pd_sub", "tok_pd_sub").await;
    let u3 = insert_test_user(&state.pool, "pd_ally", "tok_pd_ally").await;
    let u4 = insert_test_user(&state.pool, "pd_att", "tok_pd_att").await;
    for (fid, name, color, uid) in [
        (1, "宗主国", 1, u1),
        (2, "保護国", 2, u2),
        (3, "宗主同盟国", 3, u3),
        (4, "攻撃国", 4, u4),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 宗主(1)と宗主同盟国(3)が同盟
    let aid: i64 = sqlx::query_scalar(
        "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'宗主同盟',10) RETURNING id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,3,0)",
    )
    .bind(aid)
    .bind(aid)
    .execute(&state.pool)
    .await
    .unwrap();
    // 宗主(1)が保護国(2)を保護
    sqlx::query(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,1,2,?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 開戦前プレビュー: 攻撃国(4)→保護国(2) は即時相手 [1, 2]（宗主同盟国3は自動参戦しない）
    let mut conn = state.pool.acquire().await.unwrap();
    let (imm, wait) = crate::db::wars::preview_declare_opponents(&mut conn, 1, 4, 2)
        .await
        .unwrap();
    assert_eq!(imm, vec![1, 2]);
    assert!(wait.is_empty());

    // 攻撃国(4)が保護国(2)へ宣戦布告
    let war_id = crate::db::wars::declare_at_tick(&mut conn, 1, 4, 2, &now, 1)
        .await
        .unwrap();
    let rec = crate::db::wars::declaration_recipients(&mut conn, war_id, u4, 4, 2)
        .await
        .unwrap();
    assert_eq!(rec.defender_suzerain, Some(1));
    assert!(rec.defender_suzerain_allies.contains(&3));
    drop(conn);

    // 保護国(2)と宗主国(1)は即交戦、宗主同盟国(3)は未交戦
    let active_pairs: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT faction_a, faction_b, attacker_faction_id FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(active_pairs, vec![(1, 4, Some(4)), (2, 4, Some(4))]);

    // 宗主同盟国(3)には防衛側の任意参戦権があり、プレビューで攻撃国(4)が返る
    let mut conn = state.pool.acquire().await.unwrap();
    assert!(crate::db::wars::has_invitation(&mut *conn, 1, 3, Some(war_id), None)
        .await
        .unwrap());
    let (join_imm, join_wait) = crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 3)
        .await
        .unwrap();
    assert_eq!(join_imm, vec![4]);
    assert!(join_wait.is_empty());
    drop(conn);

    // 宗主同盟国(3)が任意参戦を実行 → (3, 4) で攻撃側=4 として交戦開始
    let join_resp = change_campaign(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_pd_ally"),
        Path(war_id),
        Json(WarAction::Join {
            expected_immediate: Some(vec![4]),
            expected_waiting: Some(vec![]),
        }),
    )
    .await;
    assert_eq!(join_resp.status(), StatusCode::OK);

    let after_pairs: Vec<(i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT faction_a, faction_b, attacker_faction_id FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        after_pairs,
        vec![(1, 4, Some(4)), (2, 4, Some(4)), (3, 4, Some(4))]
    );
}

#[tokio::test]
async fn protectorate_release_rejects_stale_relation_id_and_reversed_role() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4203".parse().unwrap();
    let now = crate::db::now_rfc3339();
    state.game_rules.write().protectorate_rejoin_cooldown_ticks = 0;

    let u1 = insert_test_user(&state.pool, "rel_a", "tok_rel_a").await;
    let u2 = insert_test_user(&state.pool, "rel_b", "tok_rel_b").await;
    for (fid, name, color, uid) in [(1, "勢力A", 1, u1), (2, "勢力B", 2, u2)] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let insert_rel = |suz: i64, sub: i64| {
        let pool = state.pool.clone();
        let now = now.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                 VALUES(1,?,?,?) RETURNING id",
            )
            .bind(suz)
            .bind(sub)
            .bind(&now)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // 1. A(宗主) -> B(保護) を作成し、役割不一致は 409 で拒否されることを確認
    let rel1 = insert_rel(1, 2).await;
    let notif_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let wrong_role_b = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_b"),
        Json(ProtectorateAction::Release {
            target_faction_id: 1,
            protectorate_id: rel1,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(wrong_role_b.status(), StatusCode::CONFLICT);
    let wrong_role_a = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_a"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel1,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(wrong_role_a.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM protectorates WHERE id=?")
            .bind(rel1)
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_notifications")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        notif_before
    );

    // 2. A(宗主) が正しい ID・役割で平和的解除 → 戦争は起きない
    let ok_peace = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_a"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel1,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(ok_peace.status(), StatusCode::OK);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );

    // 3. 同じペア A(宗主) -> B(保護) で再締結(rel2 != rel1) → 旧 rel1 での解除は 409
    let rel2 = insert_rel(1, 2).await;
    assert_ne!(rel1, rel2);
    let notif_before_stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let stale_id_resp = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_a"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel1,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(stale_id_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM protectorates WHERE id=?")
            .bind(rel2)
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_notifications")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        notif_before_stale
    );

    // 正しい rel2 で平和的解除
    assert_eq!(
        change_protectorate(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers("tok_rel_a"),
            Json(ProtectorateAction::Release {
                target_faction_id: 2,
                protectorate_id: rel2,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn protectorate_release_rejects_reversed_role_then_allows_independence_war() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4204".parse().unwrap();
    let now = crate::db::now_rfc3339();
    state.game_rules.write().protectorate_rejoin_cooldown_ticks = 0;

    let u1 = insert_test_user(&state.pool, "rev_a", "tok_rel_a").await;
    let u2 = insert_test_user(&state.pool, "rev_b", "tok_rel_b").await;
    for (fid, name, color, uid) in [(1, "勢力A", 1, u1), (2, "勢力B", 2, u2)] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    // 役割逆転 B(宗主) -> A(保護) (rel3) → A が旧役割 "suzerain" で解除しようとすると 409
    let rel3: i64 = sqlx::query_scalar(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,2,1,?) RETURNING id",
    )
    .bind(&now)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let notif_before_rev: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let reversed_role_resp = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_a"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel3,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(reversed_role_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM protectorates WHERE id=?")
            .bind(rel3)
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_notifications")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        notif_before_rev
    );

    // 正しい ID・役割 (rel3, "protectorate") なら独立戦争が開戦する (attacker=1, defender=2)
    let ok_indep = change_protectorate(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_rel_a"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel3,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(ok_indep.status(), StatusCode::OK);
    let war_att: Option<i64> = sqlx::query_scalar(
        "SELECT attacker_faction_id FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2",
    )
    .fetch_optional(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_att, Some(1));
}

#[tokio::test]
async fn ended_protectorate_creates_no_new_war_or_wait_when_attacker_ally_joins() {
    let setup = |with_suzerain_alliance: bool, with_truce_between_a_and_s: bool| async move {
        let state = Arc::new(AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            Board::from_terrain(100, 100, &vec![1; 10000]),
            MapGenParams::default_with_seed(1),
            1,
        ));
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.game_rules.write().protectorate_rejoin_cooldown_ticks = 0;
        let now = crate::db::now_rfc3339();

        // 1: 攻撃側A, 2: 攻撃側同盟国B, 3: 保護国P, 4: 宗主国S, 5: 宗主同盟国C(任意)
        for (fid, name, color) in [
            (1, "攻撃A", 1),
            (2, "同盟B", 2),
            (3, "保護P", 3),
            (4, "宗主S", 4),
            (5, "宗主同盟C", 5),
        ] {
            let uid = insert_test_user(&state.pool, &format!("ep_{fid}"), &format!("tok_ep_{fid}")).await;
            sqlx::query(
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)",
            )
            .bind(fid)
            .bind(name)
            .bind(color)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
                .bind(fid)
                .bind(uid)
                .execute(&state.pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
            )
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        // 攻撃側同盟: A(1), B(2)
        let att_aid: i64 = sqlx::query_scalar(
            "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'攻撃同盟',10) RETURNING id",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,2,0)",
        )
        .bind(att_aid)
        .bind(att_aid)
        .execute(&state.pool)
        .await
        .unwrap();

        if with_suzerain_alliance {
            let suz_aid: i64 = sqlx::query_scalar(
                "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'宗主同盟',11) RETURNING id",
            )
            .fetch_one(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,4,1),(1,?,5,0)",
            )
            .bind(suz_aid)
            .bind(suz_aid)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        let rel_id: i64 = sqlx::query_scalar(
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
             VALUES(1,4,3,?) RETURNING id",
        )
        .bind(&now)
        .fetch_one(&state.pool)
        .await
        .unwrap();

        if with_truce_between_a_and_s {
            sqlx::query(
                "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
                 VALUES(1,1,4,5,?)",
            )
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        let mut conn = state.pool.acquire().await.unwrap();
        let war_id = crate::db::wars::declare_at_tick(&mut conn, 1, 1, 3, &now, 1)
            .await
            .unwrap();
        drop(conn);
        (state, rel_id, war_id, now)
    };

    let addr: SocketAddr = "127.0.0.1:4205".parse().unwrap();

    // ケース1: AがPを攻撃(SはAと不可侵) → 保護解除 → Bが参戦
    // 宗主国Sが同盟加盟中でも、終了した旧保護関係だけを理由に新規交戦・待機は作らない。
    for with_suz_alliance in [false, true] {
        let (state, rel_id, war_id, now) = setup(with_suz_alliance, true).await;

        // 解除前は S が待機中、B のプレビューに S も含まれる
        let wait_before: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=4",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(wait_before, 1);

        let mut conn = state.pool.acquire().await.unwrap();
        let (imm_before, wait_before_vec) =
            crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 2)
                .await
                .unwrap();
        assert_eq!(imm_before, vec![3, 4]);
        assert!(wait_before_vec.is_empty());
        drop(conn);

        // S が P を平和的に保護解除
        assert_eq!(
            change_protectorate(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_ep_4"),
                Json(ProtectorateAction::Release {
                    target_faction_id: 3,
                    protectorate_id: rel_id,
                    role: "suzerain".into(),
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );

        // 旧宗主国Sの war_members 履歴は維持され、protectorate_active は 0、war_wait は削除される
        let (hist_pr, active): (Option<i64>, i64) = sqlx::query_as(
            "SELECT protectorate_id, protectorate_active FROM war_roster WHERE war_id=? AND fid=4",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(hist_pr, Some(rel_id));
        assert_eq!(active, 0);
        let wait_after: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=4",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(wait_after, 0);

        // B の途中参戦プレビューには保護国 P(3) だけが含まれ、旧宗主国 S(4) は含まれない
        let mut conn = state.pool.acquire().await.unwrap();
        let (imm_after, wait_after_vec) =
            crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 2)
                .await
                .unwrap();
        assert_eq!(imm_after, vec![3]);
        assert!(wait_after_vec.is_empty());

        // B が参戦 → (2, 3) のみ作成され、(2, 4) は交戦にも待機にもならない
        assert!(crate::db::wars::join_invited_at_tick(&mut conn, 1, war_id, 2, &now, 2)
            .await
            .unwrap());
        let resumed = crate::db::wars::resume_at_tick(&mut conn, 1, 1, 4, 6)
            .await
            .unwrap();
        assert!(!resumed);
        drop(conn);

        let b_s_war: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1 AND faction_a=2 AND faction_b=4",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let b_p_war: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1 AND faction_a=2 AND faction_b=3",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let a_s_war: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=4",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(b_p_war, 1);
        assert_eq!(b_s_war, 0);
        assert_eq!(a_s_war, 0);

        // B と S に不可侵がある場合も待機対象にならない
        let wait_b_s: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND defender=4",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(wait_b_s, 0);
    }

    // 対照1: 保護継続中は B の参戦で (2, 3) と (2, 4) の両方が開戦し、不可侵満了でも (1, 4) が開戦する
    {
        let (state, _rel_id, war_id, now) = setup(false, true).await;
        let mut conn = state.pool.acquire().await.unwrap();
        let (imm, _) = crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 2)
            .await
            .unwrap();
        assert_eq!(imm, vec![3, 4]);
        assert!(crate::db::wars::join_invited_at_tick(&mut conn, 1, war_id, 2, &now, 2)
            .await
            .unwrap());
        assert!(crate::db::wars::resume_at_tick(&mut conn, 1, 1, 4, 6)
            .await
            .unwrap());
        drop(conn);
        let pairs: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(pairs, vec![(1, 3), (1, 4), (2, 3), (2, 4)]);
    }

    // 対照2: 解除前に確定済みの交戦 (1, 4) は解除後も維持され、解除後の B 参戦では新規 (2, 4) は作られない
    {
        let (state, rel_id, war_id, now) = setup(true, false).await;
        assert_eq!(
            change_protectorate(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_ep_4"),
                Json(ProtectorateAction::Release {
                    target_faction_id: 3,
                    protectorate_id: rel_id,
                    role: "suzerain".into(),
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
        let mut conn = state.pool.acquire().await.unwrap();
        let (imm, _) = crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 2)
            .await
            .unwrap();
        assert_eq!(imm, vec![3]);
        assert!(crate::db::wars::join_invited_at_tick(&mut conn, 1, war_id, 2, &now, 2)
            .await
            .unwrap());
        drop(conn);
        let pairs: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(pairs, vec![(1, 3), (1, 4), (2, 3)]);
    }

    // 対照3: P が消滅して旧宗主国 S のみが残った場合、関係終了後は B の参戦資格 (has_invitation) は false
    {
        let (state, rel_id, war_id, _now) = setup(false, true).await;
        sqlx::query("DELETE FROM protectorates WHERE id=?")
            .bind(rel_id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM factions WHERE id=3")
            .execute(&state.pool)
            .await
            .unwrap();
        let mut conn = state.pool.acquire().await.unwrap();
        assert!(!crate::db::wars::has_invitation(&mut *conn, 1, 2, Some(war_id), None)
            .await
            .unwrap());
    }
}

#[tokio::test]
async fn ceasefire_terms_validation_privacy_and_counter_proposal_flow() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    // 無条件停戦 JSON の後方互換デシリアライズ
    let legacy: CeasefireProposePayload =
        serde_json::from_str(r#"{"target_faction_id":2}"#).unwrap();
    assert_eq!(legacy.target_faction_id, 2);
    assert!(legacy.terms.is_empty());
    assert!(legacy.counter_proposal_id.is_none());

    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 1;
        b.cells[idx].set_core(core);
    };
    // A(1): (10..=12, 10), 中核 (10,10)
    set_cell(&mut board, 10, 10, 1, 1, true);
    set_cell(&mut board, 11, 10, 1, 1, false);
    set_cell(&mut board, 12, 10, 1, 1, false);
    // B(2): (13..=15, 10), 中核 (15,10)（Aと(12,10)-(13,10)で隣接）
    set_cell(&mut board, 13, 10, 2, 2, false);
    set_cell(&mut board, 14, 10, 2, 2, false);
    set_cell(&mut board, 15, 10, 2, 2, true);
    // C(3): 第三勢力（遠方）
    set_cell(&mut board, 30, 30, 3, 3, true);
    // D(4): B の保護国
    set_cell(&mut board, 25, 25, 4, 4, true);

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    for (uid, tok, fname, color, terr, core) in [
        (1i64, "tok_a", "FacA", 1i64, 3i64, 1i64),
        (2, "tok_b", "FacB", 2, 3, 1),
        (3, "tok_c", "FacC", 3, 1, 1),
        (4, "tok_d", "FacD", 4, 1, 1),
    ] {
        insert_test_user(&state.pool, fname, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(uid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(uid)
        .bind(fname)
        .bind(color)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(uid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 2, 4, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 1. 検証エラー（非隣接・全領土・全中核・スパン上限超過・存在しない保護国解除・解除なしの多段保護）
    let bad_non_adj = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 11, 11]],
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_non_adj.status(), StatusCode::BAD_REQUEST);

    let bad_all_terr = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 10, 12]],
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_all_terr.status(), StatusCode::BAD_REQUEST);

    let bad_all_core = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: vec![[10, 13, 13], [10, 15, 15]],
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_all_core.status(), StatusCode::BAD_REQUEST);

    let too_many_spans: Vec<[u16; 3]> = (0..4001)
        .map(|i| [(i / 50) as u16, ((i % 50) * 2) as u16, ((i % 50) * 2) as u16])
        .collect();
    let bad_spans = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: too_many_spans,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_spans.status(), StatusCode::BAD_REQUEST);

    let bad_missing_rel = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::ReleaseProtectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_missing_rel.status(), StatusCode::CONFLICT);

    // 解除なしでは B が D の宗主国なので保護国化不可（多段保護禁止）
    let bad_multi_prot = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(bad_multi_prot.status(), StatusCode::CONFLICT);

    // 2. 同一条約内で「Dの保護解除＋AがBを保護国化」＋両方向割譲（領土交換）が成功する
    let ok_prop = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[10, 12, 12]],
                },
                CeasefireTermInput::Cession {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    spans: vec![[10, 13, 13]],
                },
                CeasefireTermInput::ReleaseProtectorate {
                    suzerain_faction_id: 2,
                    protectorate_faction_id: 4,
                },
                CeasefireTermInput::Protectorate {
                    suzerain_faction_id: 1,
                    protectorate_faction_id: 2,
                },
            ],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(ok_prop.status(), StatusCode::OK);
    let prop_body = axum::body::to_bytes(ok_prop.into_body(), 1024 * 64)
        .await
        .unwrap();
    let prop_json: serde_json::Value = serde_json::from_slice(&prop_body).unwrap();
    let prop_id = prop_json["id"].as_i64().unwrap();

    // 3. 秘匿性: 当事者(A, B)のみ詳細閲覧可、第三者(C)は 403 かつ GET /api/diplomacy でも terms が見えない
    let detail_b = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(prop_id),
    )
    .await;
    assert_eq!(detail_b.status(), StatusCode::OK);
    let detail_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_b.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail_b_json["can_accept"], true);
    assert_eq!(detail_b_json["terms"].as_array().unwrap().len(), 4);

    let detail_c = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c"),
        Path(prop_id),
    )
    .await;
    assert_eq!(detail_c.status(), StatusCode::FORBIDDEN);

    let dip_c = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_c")).await;
    let dip_c_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_c.into_body(), 1024 * 128)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(dip_c_json["ceasefire_proposals"][0].get("terms").is_none());
    assert!(dip_c_json["ceasefire_schedules"].as_array().unwrap().is_empty());

    let dip_a = get_diplomacy(ConnectInfo(addr), State(state.clone()), auth_headers("tok_a")).await;
    let dip_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_a.into_body(), 1024 * 128)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        dip_a_json["ceasefire_proposals"][0]["terms"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // 4. 逆提案: B が A の提案 ID を指定して逆提案すると、元提案が削除されクールダウンなしで新案が登録される
    let counter_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            target_faction_id: 1,
            terms: vec![CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[10, 12, 12]],
            }],
            counter_proposal_id: Some(prop_id),
        }),
    )
    .await;
    assert_eq!(counter_resp.status(), StatusCode::OK);
    let counter_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(counter_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    let counter_id = counter_json["id"].as_i64().unwrap();
    assert_ne!(counter_id, prop_id);

    let old_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(prop_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(old_exists, 0);

    // A がさらに逆提案して承認できる（却下クールダウン未発生）
    let counter_back = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::ReleaseProtectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 4,
            }],
            counter_proposal_id: Some(counter_id),
        }),
    )
    .await;
    assert_eq!(counter_back.status(), StatusCode::OK);
    let counter_back_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(counter_back.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // 条件付き提案は terms_version と expected_proposal_id が必須（未指定・不一致は 409 で提案・戦争状態を変えない）
    let detail_back = get_ceasefire_proposal(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
    )
    .await;
    assert_eq!(detail_back.status(), StatusCode::OK);
    let detail_back_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_back.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    let back_version = detail_back_json["terms_version"].as_str().unwrap().to_string();
    assert!(back_version.starts_with("v1:"));

    let acc_missing = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 5], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: None,
            expected_terms_version: None,
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_missing.status(), StatusCode::CONFLICT);

    let acc_stale = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 4], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id),
            expected_terms_version: Some("v1:0000000000000000".to_string()),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_stale.status(), StatusCode::CONFLICT);

    let acc_wrong_id = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id + 999),
            expected_terms_version: Some(back_version.clone()),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc_wrong_id.status(), StatusCode::CONFLICT);

    let still_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(counter_back_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(still_exists, 1);
    let war_still_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a = 1 AND faction_b = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_still_exists, 1);

    let acc = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 12345))),
        State(state.clone()),
        auth_headers("tok_b"),
        Path(counter_back_id),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(counter_back_id),
            expected_terms_version: Some(back_version),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(acc.status(), StatusCode::OK);

    // 発効待ち詳細 API も当事者(A, B)のみ閲覧でき、第三者(C)は 403
    let sched_a = get_scheduled_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Path(2),
    )
    .await;
    assert_eq!(sched_a.status(), StatusCode::OK);
    let sched_a_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(sched_a.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sched_a_json["is_scheduled"], true);
    assert_eq!(sched_a_json["terms"].as_array().unwrap().len(), 1);

    let sched_c = get_scheduled_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_c"),
        Path(2),
    )
    .await;
    assert_eq!(sched_c.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ceasefire_propose_rejects_shrunk_cession_and_preserves_original_proposal() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 2;
        b.cells[idx].set_core(core);
        b.cell_painters[idx] = u32::from(fid);
    };
    // A(1): (10..=12, 10), 中核 (10,10)
    set_cell(&mut board, 10, 10, 1, 1, true);
    set_cell(&mut board, 11, 10, 1, 1, false);
    set_cell(&mut board, 12, 10, 1, 1, false);
    // B(2): (13..=15, 10), 中核 (15,10)
    set_cell(&mut board, 13, 10, 2, 2, false);
    set_cell(&mut board, 14, 10, 2, 2, false);
    set_cell(&mut board, 15, 10, 2, 2, true);
    // C(3): 奪取者（(11,10) は既に C のものになった想定）
    set_cell(&mut board, 11, 10, 3, 3, false);
    set_cell(&mut board, 30, 30, 3, 3, true);

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let addr: SocketAddr = "127.0.0.1:4200".parse().unwrap();
    for (id, name, tok) in [(1i64, "A", "tok_a"), (2, "B", "tok_b"), (3, "C", "tok_c")] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 2, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();

    // 元提案 A → B（無条件）
    let orig_resp = propose_ceasefire(
        ConnectInfo(addr),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(orig_resp.status(), StatusCode::OK);
    let orig_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(orig_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    // B が逆提案: A→B は指定 2マス (11,10)-(12,10) だが (11,10) は既に C 所有で有効 1マス、B→A は 1マス不変
    let shrunk_resp = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4200))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            target_faction_id: 1,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[10, 11, 12]],
                },
                CeasefireTermInput::Cession {
                    from_faction_id: 2,
                    to_faction_id: 1,
                    spans: vec![[10, 13, 13]],
                },
            ],
            counter_proposal_id: Some(orig_id),
        }),
    )
    .await;
    assert_eq!(shrunk_resp.status(), StatusCode::CONFLICT);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(shrunk_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["code"], "cession_terms_changed");
    assert_eq!(body["diff"]["requested_cell_count"], 2);
    assert_eq!(body["diff"]["active_cell_count"], 1);
    assert_eq!(body["diff"]["lost_cell_count"], 1);
    assert_eq!(body["diff"]["active_spans"], serde_json::json!([[10, 12, 12]]));

    // 差し戻し時は元提案がそのまま残る
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE id = ?")
        .bind(orig_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // スパン合計上限 4000 / 4001 の境界確認（正規化後）
    let spans_2000: Vec<[u16; 3]> = (0..2000u16).map(|i| [i, 0, 0]).collect();
    let spans_2001: Vec<[u16; 3]> = (0..2001u16).map(|i| [i, 0, 0]).collect();
    let ok_4000 = crate::db::ceasefire_terms::validate_terms_structure(
        1,
        2,
        &[
            CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: spans_2000.clone(),
            },
            CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: spans_2000.clone(),
            },
        ],
        4096,
        4096,
    );
    assert!(ok_4000.is_ok(), "合計4000スパンは許可されること");
    let err_4001 = crate::db::ceasefire_terms::validate_terms_structure(
        1,
        2,
        &[
            CeasefireTermInput::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: spans_2000,
            },
            CeasefireTermInput::Cession {
                from_faction_id: 2,
                to_faction_id: 1,
                spans: spans_2001,
            },
        ],
        4096,
        4096,
    );
    assert!(err_4001.is_err(), "合計4001スパンは拒否されること");
}

#[tokio::test]
async fn counter_proposal_marks_both_old_notifications_read_and_keeps_new_unread() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    for (id, name, tok) in [(1i64, "A", "tok_a"), (2, "B", "tok_b")] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 1, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. A → B と B → A の両方向に既存提案を作る
    let p_a = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4301))),
        State(state.clone()),
        auth_headers("tok_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(p_a.status(), StatusCode::OK);
    let p_a_id = serde_json::from_slice::<serde_json::Value>(
        &axum::body::to_bytes(p_a.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap()["id"]
        .as_i64()
        .unwrap();

    let p_b = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4302))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            target_faction_id: 1,
            terms: vec![],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(p_b.status(), StatusCode::OK);

    // 2. B が A の提案(p_a_id)に対して逆提案（両方向の旧案が削除・置換される）
    let counter = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4303))),
        State(state.clone()),
        auth_headers("tok_b"),
        Json(CeasefireProposePayload {
            target_faction_id: 1,
            terms: vec![],
            counter_proposal_id: Some(p_a_id),
        }),
    )
    .await;
    assert_eq!(counter.status(), StatusCode::OK);

    // 3. B 側（A→B の旧案）は未読0件、A 側（B→A の旧案は既読、新案だけ未読1件）
    let b_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications
         WHERE season_id = 1 AND user_id = 2 AND action_kind = 'ceasefire_offer' AND is_read = 0",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(b_unread, 0, "B 側の旧案通知は既読になること");

    let a_rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT title, is_read FROM user_notifications
         WHERE season_id = 1 AND user_id = 1 AND action_kind = 'ceasefire_offer' ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(a_rows.len(), 2);
    assert_eq!(a_rows[0], ("停戦提案".to_string(), 1), "A 側の旧案通知は既読");
    assert_eq!(a_rows[1], ("停戦の逆提案".to_string(), 0), "A 側の新案通知のみ未読");
}

#[tokio::test]
async fn protectorate_rank_limit_and_higher_rank_requirement() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let ip_seq = std::sync::atomic::AtomicU8::new(1);
    let next_addr = || -> SocketAddr {
        let octet = ip_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("127.0.0.{octet}:4206").parse().unwrap()
    };
    let now = crate::db::now_rfc3339();
    state.game_rules.write().protectorate_rejoin_cooldown_ticks = 0;

    // 7勢力を領土差ありで用意（1位=fid1:70 ... 7位=fid7:10）
    for fid in 1..=7_i64 {
        let uid = insert_test_user(
            &state.pool,
            &format!("rk_{fid}"),
            &format!("tok_rk_{fid}"),
        )
        .await;
        let terr = (8 - fid) * 10;
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,created_at)
             VALUES(?,1,?,?,?, ?,1,?)",
        )
        .bind(fid)
        .bind(format!("勢力{fid}"))
        .bind(fid)
        .bind(uid)
        .bind(terr)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(?,?,0,?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 盤面上で 1..=7 が隣接するように配置する（5 は 6 と 7 の双方に隣接させる）
    {
        let mut board = state.board.write();
        for (fid, x, y) in [
            (1u16, 11usize, 10usize),
            (2, 12, 10),
            (3, 13, 10),
            (4, 14, 10),
            (5, 15, 10),
            (6, 16, 10),
            (7, 15, 11),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(true);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // GET /api/diplomacy に既定の上位順位上限 5 が返る
    let dip_resp = get_diplomacy(ConnectInfo(next_addr()), State(state.clone()), auth_headers("tok_rk_1")).await;
    assert_eq!(dip_resp.status(), StatusCode::OK);
    let dip_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dip_json["protectorate_suzerain_rank_limit"], 5);

    // 1. 既定上限 5: 6位→7位は宗主国提案も保護国要請も 409
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_6"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 7,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_7"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 6,
                role: "protectorate".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 2. 順位上下違反: 2位→1位は宗主国提案も保護国要請も 409
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_2"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 1,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_1"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 2,
                role: "protectorate".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // 3. 5位→6位は提案・承諾とも成立する
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_5"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 6,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_56: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=5 AND protectorate_faction_id=6",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_6"),
            Json(ProtectorateAction::Respond {
                proposal_id: prop_56,
                accept: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let rel_56: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorates WHERE season_id=1 AND suzerain_faction_id=5 AND protectorate_faction_id=6",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // 4. 締結後に宗主国(5)が最下位に転落しても既存保護国は維持され、通常通り解除できる
    sqlx::query("UPDATE factions SET territory_count=1 WHERE id=5 AND season_id=1")
        .execute(&state.pool)
        .await
        .unwrap();
    let dip_after_drop = get_diplomacy(ConnectInfo(next_addr()), State(state.clone()), auth_headers("tok_rk_5")).await;
    assert_eq!(dip_after_drop.status(), StatusCode::OK);
    let dip_after_drop_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dip_after_drop.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dip_after_drop_json["protectorates"].as_array().unwrap().len(), 1);
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_5"),
            Json(ProtectorateAction::Release {
                target_faction_id: 6,
                protectorate_id: rel_56,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    // 領土を元に戻す
    sqlx::query("UPDATE factions SET territory_count=30 WHERE id=5 AND season_id=1")
        .execute(&state.pool)
        .await
        .unwrap();

    // 5. 提案後にリアルタイム順位が変動し、承諾時に宗主国が6位へ転落した場合は 409
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_5"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 7,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_drop: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=5 AND protectorate_faction_id=7",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    // 6位(fid=6)を 35 にして fid=5 を6位へ転落させる（5=30 > 7=10 だが圏外）
    sqlx::query("UPDATE factions SET territory_count=35 WHERE id=6 AND season_id=1")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_7"),
            Json(ProtectorateAction::Respond {
                proposal_id: prop_drop,
                accept: true,
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("DELETE FROM protectorate_proposals WHERE id=?")
        .bind(prop_drop)
        .execute(&state.pool)
        .await
        .unwrap();

    // 6. 提案後に保護国が宗主国を逆転した場合は 409
    // 現在順位: 1(70), 2(60), 3(50), 4(40), 6(35), 5(30), 7(10)
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_3"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 4,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_rev: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=3 AND protectorate_faction_id=4",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE factions SET territory_count=55 WHERE id=4 AND season_id=1")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_4"),
            Json(ProtectorateAction::Respond {
                proposal_id: prop_rev,
                accept: true,
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("DELETE FROM protectorate_proposals WHERE id=?")
        .bind(prop_rev)
        .execute(&state.pool)
        .await
        .unwrap();

    // 7. 上限 0（制限なし）のとき: 6位(fid=5,30)→7位(fid=7,10)は成立するが、
    //    逆向き（下位 fid=7 → 上位 fid=6）は依然として 409
    state.game_rules.write().protectorate_suzerain_rank_limit = 0;
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_7"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 6,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_5"),
            Json(ProtectorateAction::Propose {
                target_faction_id: 7,
                role: "suzerain".into(),
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
    let prop_unlim: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=5 AND protectorate_faction_id=7",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        change_protectorate(
            ConnectInfo(next_addr()),
            State(state.clone()),
            auth_headers("tok_rk_7"),
            Json(ProtectorateAction::Respond {
                proposal_id: prop_unlim,
                accept: true,
            }),
        )
        .await
        .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn sibling_protectorates_war_keeps_suzerain_out_while_unrelated_attack_defends_and_independence_war_works() {
    let pool = init_memory_db().await.unwrap();
    let now = crate::db::now_rfc3339();
    for (fid, name, color) in [
        (1i64, "宗主S", 1i64),
        (2i64, "保護P1", 2i64),
        (3i64, "保護P2", 3i64),
        (4i64, "第三国X", 4i64),
    ] {
        let uid = insert_test_user(&pool, &format!("sib_{fid}"), &format!("tok_sib_{fid}")).await;
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,?,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(uid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?,?,?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,1,2,?1),(1,1,3,?1)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 1. 同一宗主国を持つ保護国同士(P1->P2): 宣戦確認・防衛展開・待機で宗主国Sは巻き込まれない
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let (imm, wait) = crate::db::wars::preview_declare_opponents(&mut tx, 1, 2, 3)
        .await
        .unwrap();
    assert_eq!(imm, vec![3]);
    assert!(wait.is_empty());
    let sib_war = crate::db::wars::declare_at_tick(&mut tx, 1, 2, 3, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 AND war_id=? ORDER BY faction_a, faction_b",
    )
    .bind(sib_war)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(wars, vec![(2, 3)], "宗主国Sは保護国P1/P2と交戦しないこと");
    let wait_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=?")
        .bind(sib_war)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(wait_cnt, 0);

    // 待機満了(resume_at_tick)でも保護関係のある組(1, 2)を交戦させない
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id)
         SELECT ?, f.id, f.name, NULL, 0, 1, p.id FROM factions f
         JOIN protectorates p ON p.season_id=1 AND p.suzerain_faction_id=f.id AND p.protectorate_faction_id=3
         WHERE f.id=1",
    )
    .bind(sib_war)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,2,1)")
        .bind(sib_war)
        .execute(&mut *tx)
        .await
        .unwrap();
    let resumed = crate::db::wars::resume_at_tick(&mut tx, 1, 1, 2, 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!resumed, "直接保護関係がある組は待機満了でも開戦しないこと");

    // 2. 無関係国X(4)が保護国P2(3)へ侵攻: 宗主国S(1)は通常どおり自動防衛参戦する
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let (imm_x, wait_x) = crate::db::wars::preview_declare_opponents(&mut tx, 1, 4, 3)
        .await
        .unwrap();
    assert_eq!(imm_x, vec![1, 3]);
    assert!(wait_x.is_empty());
    let x_war = crate::db::wars::declare_at_tick(&mut tx, 1, 4, 3, &now, 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let x_wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 AND war_id=? ORDER BY faction_a, faction_b",
    )
    .bind(x_war)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(x_wars, vec![(1, 4), (3, 4)]);

    // 3. 保護解除後は旧保護国P1と旧宗主国Sの間で独立戦争を開始できる
    sqlx::query("DELETE FROM protectorates WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=2")
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let ind_war = crate::db::wars::declare_at_tick(&mut tx, 1, 2, 1, &now, 3)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let ind_wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 AND war_id=? ORDER BY faction_a, faction_b",
    )
    .bind(ind_war)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(ind_wars, vec![(1, 2)]);
}

#[tokio::test]
async fn indirect_non_aggression_excludes_allied_suzerain_from_auto_defense_wait_resume_and_notices() {
    for with_truce in [false, true] {
        let pool = init_memory_db().await.unwrap();
        let now = crate::db::now_rfc3339();
        let mut uids = [0i64; 5];
        for (fid, name, prot_ticks) in [
            (1i64, "宗主A", 0i64),
            (2i64, "宗主B", 5i64),
            (3i64, "保護P", 0i64),
            (4i64, "保護Q", 0i64),
        ] {
            let uid = insert_test_user(
                &pool,
                &format!("ind_{with_truce}_{fid}"),
                &format!("tok_ind_{with_truce}_{fid}"),
            )
            .await;
            uids[fid as usize] = uid;
            sqlx::query(
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,protection_remaining_ticks,created_at)
                 VALUES(?,1,?,?,?,1,1,0,1,?,?)",
            )
            .bind(fid)
            .bind(name)
            .bind(fid)
            .bind(uid)
            .bind(prot_ticks)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
                .bind(fid)
                .bind(uid)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?,?,?)")
                .bind(fid)
                .bind(uid)
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
        }
        let aid: i64 = sqlx::query_scalar(
            "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'宗主同盟',10) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,2,0)",
        )
        .bind(aid)
        .bind(aid)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
             VALUES(1,1,3,?1),(1,2,4,?1)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        if with_truce {
            sqlx::query(
                "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
                 VALUES(1,2,3,3,?)",
            )
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        }

        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        let (imm, wait) = crate::db::wars::preview_declare_opponents(&mut tx, 1, 3, 4)
            .await
            .unwrap();
        assert_eq!(imm, vec![4], "with_truce={with_truce}: P->Q宣戦確認に間接不可侵のBを含めない");
        assert!(wait.is_empty(), "with_truce={with_truce}: 待機にもBを含めない");
        let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 3, 4, &now, 1)
            .await
            .unwrap();
        let recipients =
            crate::db::wars::declaration_recipients(&mut tx, war_id, uids[3], 3, 4)
                .await
                .unwrap();
        tx.commit().await.unwrap();

        let wars: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 AND war_id=? ORDER BY faction_a, faction_b",
        )
        .bind(war_id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(wars, vec![(3, 4)], "with_truce={with_truce}: P-Qだけ開戦すること");

        let wait_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=?")
            .bind(war_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(wait_cnt, 0);

        let b_in_members: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM war_members WHERE war_id=? AND fid IN (1, 2))",
        )
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!b_in_members, "with_truce={with_truce}: BおよびBの同盟国Aは参戦名簿に入らない");
        assert_eq!(recipients.defender_suzerain, None);
        assert!(recipients.defender_suzerain_allies.is_empty());

        let b_prot: i64 =
            sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id=2")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(b_prot, 5, "with_truce={with_truce}: 不参加のBの設立保護は解除されない");

        // 待機満了(resume_at_tick)でも間接不可侵ペア(B=2, P=3)は開戦させない
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        sqlx::query(
            "INSERT OR IGNORE INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id)
             SELECT ?, f.id, f.name, NULL, 0, 1, p.id FROM factions f
             JOIN protectorates p ON p.season_id=1 AND p.suzerain_faction_id=f.id AND p.protectorate_faction_id=4
             WHERE f.id=2",
        )
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,3,2)")
            .bind(war_id)
            .execute(&mut *tx)
            .await
            .unwrap();
        let resumed = crate::db::wars::resume_at_tick(&mut tx, 1, 2, 3, 2)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(!resumed, "with_truce={with_truce}: 間接不可侵ペアは待機満了でも開戦しない");
    }
}

#[tokio::test]
async fn independence_release_rejects_reconciled_extinct_suzerain_without_side_effects() {
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &vec![1; 10000]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().protectorate_rejoin_cooldown_ticks = 5;
    let now = crate::db::now_rfc3339();

    // 生存保護国A(1)、復旧で滅亡確定済みの宗主B(2)、Bの生存同盟国C(3)
    for (fid, name, is_extinct, prot_ticks) in [
        (1i64, "生存保護A", 0i64, 4i64),
        (2i64, "滅亡宗主B", 1i64, 3i64),
        (3i64, "生存同盟C", 0i64, 6i64),
    ] {
        let uid = insert_test_user(&state.pool, &format!("ext_{fid}"), &format!("tok_ext_{fid}")).await;
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,protection_remaining_ticks,created_at)
             VALUES(?,1,?,?,?,?,?,?,1,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(uid)
        .bind(if is_extinct == 0 { 1i64 } else { 0i64 })
        .bind(if is_extinct == 0 { 1i64 } else { 0i64 })
        .bind(is_extinct)
        .bind(prot_ticks)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?,?,?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'BC同盟',10) RETURNING id")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,2,1),(1,?,3,0)")
        .bind(aid)
        .bind(aid)
        .execute(&state.pool)
        .await
        .unwrap();
    let rel_id: i64 = sqlx::query_scalar(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,2,1,?) RETURNING id",
    )
    .bind(&now)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let resp = change_protectorate(
        ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 49100))),
        State(state.clone()),
        auth_headers("tok_ext_1"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel_id,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // 副作用（戦争・待機・保護Tick変更・通知・ログ・クールダウン）がないこと
    let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let wait_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let cd_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorate_cooldowns WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let notif_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE season_id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let prot_ticks: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, protection_remaining_ticks FROM factions WHERE season_id=1 ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!((wars_cnt, wait_cnt, cd_cnt, notif_cnt, log_cnt), (0, 0, 0, 0, 0));
    assert_eq!(prot_ticks, vec![(1, 4), (2, 3), (3, 6)]);
    let rel_still_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM protectorates WHERE id=? AND season_id=1)",
    )
    .bind(rel_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(rel_still_exists, "409拒否後も保護国関係が維持されていること");

    // 初回TickでBが解散・削除された後も A-C 戦は存在しない
    sqlx::query("DELETE FROM factions WHERE id=2 AND season_id=1")
        .execute(&state.pool)
        .await
        .unwrap();
    let ac_war: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=3)",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(!ac_war);
}

#[tokio::test]
async fn resume_at_tick_checks_current_alliances_after_suzerain_switches_alliance() {
    async fn run_case(join_attackers_alliance: bool) -> bool {
        let pool = init_memory_db().await.unwrap();
        let now = crate::db::now_rfc3339();
        for (fid, name) in [(1i64, "攻撃A"), (2i64, "保護P"), (3i64, "宗主S")] {
            sqlx::query(
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
                 VALUES(?,1,?,?,0,1,1,0,1,?)",
            )
            .bind(fid)
            .bind(name)
            .bind(fid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        }
        let att_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'攻撃同盟',10) RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        let old_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'旧同盟',11) RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        let other_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'無関係同盟',12) RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,3,1)")
            .bind(att_aid)
            .bind(old_aid)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        // A(1) と S(3) は停戦中 -> A(1) が P(2) へ宣戦し、S(3) は防衛待機に入る
        sqlx::query("INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at) VALUES(1,1,3,2,?)")
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // 停戦中に S(3) が旧同盟を抜け、攻撃側同盟 or 無関係な同盟へ加入する
        sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=3")
            .execute(&pool)
            .await
            .unwrap();
        let target_aid = if join_attackers_alliance { att_aid } else { other_aid };
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,0)")
            .bind(target_aid)
            .execute(&pool)
            .await
            .unwrap();

        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        let resumed = crate::db::wars::resume_at_tick(&mut tx, 1, 1, 3, 3)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        resumed
    }

    assert!(!run_case(true).await, "停戦中に相手と同じ同盟へ入った場合は満了時に同盟内で開戦しないこと");
    assert!(run_case(false).await, "無関係な同盟へ移った場合は正当な防衛待機から開戦すること");
}

#[tokio::test]
async fn independence_war_excludes_reconciled_extinct_suzerain_ally_through_first_tick() {
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1; 10000]);
    for (x, y, fid) in [(5usize, 5usize, 1u16), (15, 5, 2)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let pool = init_memory_db().await.unwrap();
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = crate::db::now_rfc3339();

    // 生存保護国A(1)、生存宗主国B(2)、復旧で滅亡確定済みのB同盟国C(3, is_extinct=1)
    let mut uid_c = 0i64;
    for (fid, name, is_extinct, prot_ticks) in [
        (1i64, "生存保護A", 0i64, 0i64),
        (2i64, "生存宗主B", 0i64, 3i64),
        (3i64, "滅亡同盟C", 1i64, 5i64),
    ] {
        let uid = insert_test_user(&state.pool, &format!("exa_{fid}"), &format!("tok_exa_{fid}")).await;
        if fid == 3 {
            uid_c = uid;
        }
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,protection_remaining_ticks,created_at)
             VALUES(?,1,?,?,?,?,?,?,1,?,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(uid)
        .bind(if is_extinct == 0 { 1i64 } else { 0i64 })
        .bind(if is_extinct == 0 { 1i64 } else { 0i64 })
        .bind(is_extinct)
        .bind(prot_ticks)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?,?,?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'BC同盟',10) RETURNING id")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,2,1),(1,?,3,0)")
        .bind(aid)
        .bind(aid)
        .execute(&state.pool)
        .await
        .unwrap();
    let rel_id: i64 = sqlx::query_scalar(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,2,1,?) RETURNING id",
    )
    .bind(&now)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let resp = change_protectorate(
        ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 49101))),
        State(state.clone()),
        auth_headers("tok_exa_1"),
        Json(ProtectorateAction::Release {
            target_faction_id: 2,
            protectorate_id: rel_id,
            role: "protectorate".into(),
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // A-B 戦は成立し、滅亡確定済みの C は名簿・交戦・待機・保護解除・開戦通知に含まれない
    let wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(wars, vec![(1, 2)]);
    let c_in_members: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM war_members WHERE fid=3)")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let c_in_wait: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM war_wait WHERE attacker=3 OR defender=3)")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let c_prot: i64 = sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id=3")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let c_notifs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE user_id=?")
        .bind(uid_c)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(!c_in_members, "滅亡確定済み同盟国Cは名簿に含まれないこと");
    assert!(!c_in_wait, "滅亡確定済み同盟国Cは待機に含まれないこと");
    assert_eq!(c_prot, 5, "滅亡確定済み同盟国Cの設立保護は変更されないこと");
    assert_eq!(c_notifs, 0, "滅亡確定済み同盟国Cに防衛通知を送らないこと");

    // 実際の初回Tickを通しても C が解散され、A-B 戦のみ継続する
    state.execute_hourly_tick(true).await.unwrap();
    let c_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factions WHERE id=3)")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let wars_after: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 ORDER BY faction_a, faction_b",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(!c_exists, "初回Tickで滅亡確定済み同盟国Cが解散されること");
    assert_eq!(wars_after, vec![(1, 2)], "初回Tick後もA-B戦が維持されること");
}

#[tokio::test]
async fn legal_alliance_switch_through_api_and_real_tick_truce_expiry() {
    async fn run_case(join_attackers_alliance: bool) -> (bool, i64, i64, bool) {
        let params = MapGenParams::default_with_seed(1);
        let mut board = Board::from_terrain(100, 100, &vec![1; 10000]);
        for (x, y, fid) in [
            (5usize, 5usize, 1u16), // 無所属A
            (15, 5, 2),             // 保護国P
            (25, 5, 3),             // 宗主国S
            (35, 5, 4),             // Sの旧同盟国H
            (45, 5, 5),             // 無関係同盟員U1
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = fid as u8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
        }
        let pool = init_memory_db().await.unwrap();
        {
            let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
            crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.game_rules.write().alliance_rejoin_cooldown_ticks = 0;
        let now = crate::db::now_rfc3339();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 49200));

        for (fid, name, prot_ticks) in [
            (1i64, "無所属A", 0i64),
            (2i64, "保護P", 0i64),
            (3i64, "宗主S", 5i64),
            (4i64, "同盟H", 0i64),
            (5i64, "無関係U1", 0i64),
        ] {
            let uid = insert_test_user(
                &state.pool,
                &format!("lsw_{join_attackers_alliance}_{fid}"),
                &format!("tok_lsw_{join_attackers_alliance}_{fid}"),
            )
            .await;
            sqlx::query(
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,protection_remaining_ticks,created_at)
                 VALUES(?,1,?,?,?,1,1,0,1,?,?)",
            )
            .bind(fid)
            .bind(name)
            .bind(fid)
            .bind(uid)
            .bind(prot_ticks)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query("UPDATE users SET faction_id=? WHERE id=?")
                .bind(fid)
                .bind(uid)
                .execute(&state.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?,?,?)")
                .bind(fid)
                .bind(uid)
                .bind(&now)
                .execute(&state.pool)
                .await
                .unwrap();
        }

        // 旧同盟(SH)と無関係同盟(U)を作成
        let sh_aid: i64 = sqlx::query_scalar(
            "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'SH同盟',10) RETURNING id",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0)",
        )
        .bind(sh_aid)
        .bind(sh_aid)
        .execute(&state.pool)
        .await
        .unwrap();
        let u_aid: i64 = sqlx::query_scalar(
            "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'U同盟',11) RETURNING id",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,5,1)",
        )
        .bind(u_aid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
             VALUES(1,3,2,?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

        // 1. A-S 停戦(残り1Tick)のもとで A(1) が P(2) へ宣戦 -> S(3) は防衛待機、H(4) が防衛参戦
        sqlx::query(
            "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
             VALUES(1,1,3,1,?)",
        )
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
            .await
            .unwrap();
        let h_joined = crate::db::wars::join_invited(&mut tx, 1, war_id, 4, &now)
            .await
            .unwrap();
        assert!(h_joined, "H(4)が防衛参戦すること");
        tx.commit().await.unwrap();

        // 2. A-H 戦を残して A-P だけ個別停戦（archive_war により A-H が残るため war_wait(1,3) は保持される）
        sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2")
            .execute(&state.pool)
            .await
            .unwrap();
        let wait_before_leave: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=3",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(wait_before_leave, 1, "A-H 戦が残るため A-S 防衛待機は維持されること");

        // 3. S(3) が旧同盟 SH を通常APIで脱退
        let leave_resp = change_alliance(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(&format!("tok_lsw_{join_attackers_alliance}_3")),
            Json(AllianceAction::Leave { alliance_id: sh_aid }),
        )
        .await;
        assert_eq!(leave_resp.status(), StatusCode::OK);

        // 4. A が設立した新同盟（または無関係な U 同盟）へ S(3) が通常APIで合法的に加入
        let (target_aid, inviter_tok) = if join_attackers_alliance {
            let create_resp = change_alliance(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers(&format!("tok_lsw_{join_attackers_alliance}_1")),
                Json(AllianceAction::Create {
                    name: "A同盟".into(),
                    color_id: 20,
                }),
            )
            .await;
            assert_eq!(create_resp.status(), StatusCode::OK);
            let a_aid: i64 = sqlx::query_scalar(
                "SELECT alliance_id FROM alliance_members WHERE season_id=1 AND faction_id=1",
            )
            .fetch_one(&state.pool)
            .await
            .unwrap();
            (a_aid, format!("tok_lsw_{join_attackers_alliance}_1"))
        } else {
            (u_aid, format!("tok_lsw_{join_attackers_alliance}_5"))
        };
        let inv_resp = change_alliance(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(&inviter_tok),
            Json(AllianceAction::Invite {
                alliance_id: target_aid,
                faction_id: 3,
            }),
        )
        .await;
        assert_eq!(inv_resp.status(), StatusCode::OK);
        let invite_id: i64 = sqlx::query_scalar(
            "SELECT id FROM alliance_invites WHERE season_id=1 AND alliance_id=? AND faction_id=3",
        )
        .bind(target_aid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let acc_resp = change_alliance(
            ConnectInfo(addr),
            State(state.clone()),
            auth_headers(&format!("tok_lsw_{join_attackers_alliance}_3")),
            Json(AllianceAction::Respond {
                invite_id,
                accept: true,
            }),
        )
        .await;
        assert_eq!(acc_resp.status(), StatusCode::OK);

        // 5. 実際の Tick 処理で A-S 停戦を満了させる
        state.execute_hourly_tick(true).await.unwrap();

        let as_war: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=3)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let wait_after: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=3",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let s_prot_after: i64 = sqlx::query_scalar(
            "SELECT protection_remaining_ticks FROM factions WHERE id=3 AND season_id=1",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let ah_war: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=4)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        (as_war, wait_after, s_prot_after, ah_war)
    }

    let same = run_case(true).await;
    assert_eq!(same, (false, 0, 4, true), "同盟合流後はA-S戦なし・待機解消・保護維持(5->4)・A-H戦維持");

    let other = run_case(false).await;
    assert_eq!(other, (true, 0, 0, true), "無関係同盟へ移籍した対照ではA-S戦成立・待機解消・保護解除・A-H戦維持");
}

#[tokio::test]
async fn joint_ceasefire_closes_stale_defender_invite_while_keeping_exited_suzerain_war() {
    let pool = init_memory_db().await.unwrap();
    let now = crate::db::now_rfc3339();
    for (fid, name) in [
        (1i64, "攻撃A"),
        (2i64, "保護P"),
        (3i64, "脱退宗主S"),
        (4i64, "防衛同盟T"),
        (5i64, "未参戦同盟U"),
        (6i64, "別戦役敵B"),
        (7i64, "別戦役同盟C"),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid_def: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'防衛同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0),(1,?,5,0)")
        .bind(aid_def)
        .bind(aid_def)
        .bind(aid_def)
        .execute(&pool)
        .await
        .unwrap();
    let aid_other: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'別同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,6,1),(1,?,7,0)")
        .bind(aid_other)
        .bind(aid_other)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 戦役1: A(1) -> P(2)、S(3)自動参戦、T(4)防衛参戦、U(5)未参戦招待
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    assert!(crate::db::wars::join_invited(&mut tx, 1, war_id, 4, &now).await.unwrap());
    // 別戦役2: 対象外の確認用（declare_at_tick で C(7) が未参戦招待済み）
    let war_other = crate::db::wars::declare_at_tick(&mut tx, 1, 6, 2, &now, 1)
        .await
        .unwrap();
    // 戦績を記録
    sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=3, faction_b_captures=2 WHERE war_id=? AND faction_a=1 AND faction_b=3")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    // A-P を個別停戦、S(3) が防衛同盟を脱退（A-S と A-T が残る）
    sqlx::query("DELETE FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=2")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=3")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // 発効前: U(5) には招待がある
    assert!(crate::db::wars::has_invitation(&pool, 1, 5, Some(war_id), None).await.unwrap());

    // T 側の一括停戦を発効させる
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let ended = crate::db::ceasefires::end_joint_at_tick(&mut tx, 1, war_id, 5, &now, 2)
        .await
        .unwrap();
    assert!(ended);
    tx.commit().await.unwrap();

    // A-S と戦績は保持され、A-T は終了、U(5) の旧招待は失効、別戦役 C(7) の招待は維持
    let as_stats: Option<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=3",
    )
    .bind(war_id)
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert_eq!(as_stats, Some((3, 2)), "A-S戦と戦績が保持されること");
    let at_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=? AND faction_a=1 AND faction_b=4)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!at_exists, "A-T戦は一括停戦で終了すること");
    assert!(
        !crate::db::wars::has_invitation(&pool, 1, 5, Some(war_id), None).await.unwrap(),
        "停戦した同盟の未参戦国U(5)の招待・API参戦資格が失効すること"
    );
    let u_in_members: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_members WHERE war_id=? AND fid=5)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!u_in_members, "U(5)の古い招待行が削除されること");
    assert!(
        crate::db::wars::has_invitation(&pool, 1, 7, Some(war_other), None).await.unwrap(),
        "別戦役の正当な招待には影響しないこと"
    );
}

#[tokio::test]
async fn extinct_factions_cannot_declare_join_or_grant_suzerain_alliance_invites() {
    let pool = init_memory_db().await.unwrap();
    let now = crate::db::now_rfc3339();
    for (fid, name, is_extinct) in [
        (1i64, "生存攻撃A", 0i64),
        (2i64, "生存保護P", 0i64),
        (3i64, "滅亡宗主S", 1i64),
        (4i64, "生存S同盟員D", 0i64),
        (5i64, "滅亡攻撃E", 1i64),
        (6i64, "招待後滅亡I", 0i64),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,?,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(is_extinct)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid_s: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'S同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0)")
        .bind(aid_s)
        .bind(aid_s)
        .execute(&pool)
        .await
        .unwrap();
    let aid_a: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'A同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,6,0)")
        .bind(aid_a)
        .bind(aid_a)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 1. 滅亡確定済みの勢力 E(5) からの宣戦は書き込み前に拒否される
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let err = crate::db::wars::declare_at_tick(&mut tx, 1, 5, 2, &now, 1).await;
    assert!(err.is_err(), "滅亡確定済み勢力は宣戦できないこと");
    tx.rollback().await.unwrap();
    let camp_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaigns").fetch_one(&pool).await.unwrap();
    let hist_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_history").fetch_one(&pool).await.unwrap();
    assert_eq!((camp_cnt, hist_cnt), (0, 0));

    // 2. 生存A(1) が生存保護国P(2) へ宣戦 -> 滅亡宗主S(3) とその同盟員D(4) に防衛枠・招待を作らない
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let sd_in_members: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_members WHERE war_id=? AND fid IN (3, 4))",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!sd_in_members, "滅亡宗主国Sおよびその同盟員Dに防衛枠・招待を作らないこと");
    assert!(!crate::db::wars::has_invitation(&pool, 1, 4, Some(war_id), None).await.unwrap());

    // 3. 招待後に滅亡確定した同盟員 I(6) は途中参戦できない
    assert!(crate::db::wars::has_invitation(&pool, 1, 6, Some(war_id), None).await.unwrap());
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=6")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!crate::db::wars::has_invitation(&pool, 1, 6, Some(war_id), None).await.unwrap());
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let joined = crate::db::wars::join_invited_at_tick(&mut tx, 1, war_id, 6, &now, 2)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!joined, "招待後に滅亡確定した国は途中参戦できないこと");
    let i_wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a=6 OR faction_b=6")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(i_wars, 0);
}

#[tokio::test]
async fn ceasefire_protectorate_term_enforces_rank_limit_and_higher_rank() {
    use crate::db::ceasefire_terms::CeasefireTermInput;

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.current_game_rules();
        rules.protectorate_suzerain_rank_limit = 1;
        *state.game_rules.write() = rules;
    }

    // 3 勢力作成: 1位(id=1, terr=100), 2位(id=2, terr=50), 3位(id=3, terr=10)
    for (id, name, tok, terr) in [
        (1i64, "Rank1", "tok_cf_rk_1", 100i64),
        (2, "Rank2", "tok_cf_rk_2", 50),
        (3, "Rank3", "tok_cf_rk_3", 10),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .bind(terr)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 2, 3, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    // 盤面上で 1-2-3 が隣接するように配置する
    {
        let mut board = state.board.write();
        for (x, fid) in [(10usize, 1u16), (11, 2), (12, 3)] {
            let idx = board.idx(x, 10);
            board.cells[idx].terrain = 1;
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(true);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 下位(2位) → 上位(1位) を保護国化: 409
    let resp_lower = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4401))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            target_faction_id: 1,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 1,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_lower.status(), StatusCode::CONFLICT);

    // 2. 2位 → 3位 を保護国化（上限=1 の圏外）: 409
    let resp_out_of_limit = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4402))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            target_faction_id: 3,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_out_of_limit.status(), StatusCode::CONFLICT);

    // 3. 上位(1位) → 下位(2位) を保護国化（上限=1 の圏内）: 200
    let resp_ok = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4403))),
        State(state.clone()),
        auth_headers("tok_cf_rk_1"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_ok.status(), StatusCode::OK);

    // 4. 上限=0（無制限）にすると 2位 → 3位 も 200 になる
    {
        let mut rules = state.current_game_rules();
        rules.protectorate_suzerain_rank_limit = 0;
        *state.game_rules.write() = rules;
    }
    let resp_unlim = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 4], 4404))),
        State(state.clone()),
        auth_headers("tok_cf_rk_2"),
        Json(CeasefireProposePayload {
            target_faction_id: 3,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 2,
                protectorate_faction_id: 3,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_unlim.status(), StatusCode::OK);
}

#[tokio::test]
async fn protectorate_requires_land_adjacency_or_shared_port_sea() {
    use crate::db::ceasefire_terms::{CeasefireTermInput, PROTECTORATE_CONNECTIVITY_ERR};

    // 海: x=10..=15, y=10..=15 を初期地形に含めて生成する（topology キャッシュと一致させる）
    let mut terrain = vec![1u8; 50 * 50];
    for y in 10..=15 {
        for x in 10..=15 {
            terrain[y * 50 + x] = 0;
        }
    }
    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &terrain),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.current_game_rules();
        rules.protectorate_max_subjects = 5;
        *state.game_rules.write() = rules;
    }

    // 1: 宗主国(西岸に港), 2: 内陸で非隣接, 3: 東岸に港, 4: 1に直接隣接, 5: 提案後に港を失う
    for (id, name, tok, terr) in [
        (1i64, "PortSuz", "tok_conn_1", 100i64),
        (2, "InlandSub", "tok_conn_2", 10),
        (3, "PortSub", "tok_conn_3", 10),
        (4, "AdjSub", "tok_conn_4", 10),
        (5, "LostPortSub", "tok_conn_5", 10),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, 1, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .bind(terr)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    {
        let mut board = state.board.write();
        // 勢力1: (9, 12) 中核沿岸
        let i1 = board.idx(9, 12);
        board.cells[i1].faction_id = 1;
        board.cells[i1].set_core(true);
        // 勢力2: (30, 30) 内陸孤立
        let i2 = board.idx(30, 30);
        board.cells[i2].faction_id = 2;
        board.cells[i2].set_core(true);
        // 勢力3: (16, 12) 同じ海の対岸中核沿岸
        let i3 = board.idx(16, 12);
        board.cells[i3].faction_id = 3;
        board.cells[i3].set_core(true);
        // 勢力4: (8, 12) 勢力1に直接隣接
        let i4 = board.idx(8, 12);
        board.cells[i4].faction_id = 4;
        board.cells[i4].set_core(true);
        // 勢力5: 同じ海の対岸中核沿岸 (16, 13) + 内陸中核 (40, 40)
        let i5_port = board.idx(16, 13);
        board.cells[i5_port].faction_id = 5;
        board.cells[i5_port].set_core(true);
        let i5_inland = board.idx(40, 40);
        board.cells[i5_inland].faction_id = 5;
        board.cells[i5_inland].set_core(true);
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 平時の同じ組 (1, 2) で通常提案 → 地理条件による 409・理由一致・未保存
    let resp_inland = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4501))),
        State(state.clone()),
        auth_headers("tok_conn_1"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 2,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(resp_inland.status(), StatusCode::CONFLICT);
    let inland_body = String::from_utf8(
        axum::body::to_bytes(resp_inland.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        inland_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "expected connectivity error, got: {inland_body}"
    );
    let prop_count_12: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(prop_count_12, 0, "拒否された提案は保存されないこと");

    // 2. 交戦を作って同じ組 (1, 2) の停戦保護国化提案を検証 → 地理条件による 409・理由一致
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    let resp_cf_inland = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4502))),
        State(state.clone()),
        auth_headers("tok_conn_1"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(resp_cf_inland.status(), StatusCode::CONFLICT);
    let cf_body = String::from_utf8(
        axum::body::to_bytes(resp_cf_inland.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        cf_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "expected connectivity error for ceasefire, got: {cf_body}"
    );

    // 3a. 正常系: 直接隣接 (1 -> 4) は提案・承諾とも 200
    let resp_adj = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4503))),
        State(state.clone()),
        auth_headers("tok_conn_1"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 4,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(resp_adj.status(), StatusCode::OK);
    let pid_adj: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=4",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let resp_adj_accept = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 4], 4504))),
        State(state.clone()),
        auth_headers("tok_conn_4"),
        Json(ProtectorateAction::Respond {
            proposal_id: pid_adj,
            accept: true,
        }),
    )
    .await;
    assert_eq!(resp_adj_accept.status(), StatusCode::OK);

    // 3b. 正常系: 同じ海域の発進港で繋がる勢力同士 (1 -> 3) は提案・承諾とも 200
    let resp_port = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 5], 4505))),
        State(state.clone()),
        auth_headers("tok_conn_1"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 3,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(resp_port.status(), StatusCode::OK);
    let pid: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let resp_accept = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 6], 4506))),
        State(state.clone()),
        auth_headers("tok_conn_3"),
        Json(ProtectorateAction::Respond {
            proposal_id: pid,
            accept: true,
        }),
    )
    .await;
    assert_eq!(resp_accept.status(), StatusCode::OK);

    // 4. 提案後に唯一の接点（港）を失ってから承諾 → 409・理由一致・関係未作成
    let resp_lost_prop = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 7], 4507))),
        State(state.clone()),
        auth_headers("tok_conn_1"),
        Json(ProtectorateAction::Propose {
            target_faction_id: 5,
            role: "suzerain".into(),
        }),
    )
    .await;
    assert_eq!(resp_lost_prop.status(), StatusCode::OK);
    let pid_lost: i64 = sqlx::query_scalar(
        "SELECT id FROM protectorate_proposals WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=5",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    {
        let mut board = state.board.write();
        let i5_port = board.idx(16, 13);
        board.cells[i5_port].faction_id = 0;
        board.cells[i5_port].set_core(false);
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }
    let resp_lost_accept = change_protectorate(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 8], 4508))),
        State(state.clone()),
        auth_headers("tok_conn_5"),
        Json(ProtectorateAction::Respond {
            proposal_id: pid_lost,
            accept: true,
        }),
    )
    .await;
    assert_eq!(resp_lost_accept.status(), StatusCode::CONFLICT);
    let lost_body = String::from_utf8(
        axum::body::to_bytes(resp_lost_accept.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        lost_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "expected connectivity error on accept after port loss, got: {lost_body}"
    );
    let rel_15_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=5)",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(!rel_15_exists, "接点喪失後の承諾で保護国関係が作成されないこと");
}

#[tokio::test]
async fn ceasefire_composite_protectorate_rejects_disconnecting_cession_on_propose_detail_and_accept() {
    use crate::db::ceasefire_terms::{
        serialize_terms, terms_version_token, CeasefireTerm, CeasefireTermInput,
        PROTECTORATE_CONNECTIVITY_ERR,
    };

    let state = Arc::new(AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1u8; 50 * 50]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // A(1): terr=4, core=3 (本土(2,2),(3,2),(4,2) + 飛び地(34,35)), B(2): terr=1, core=1 ((35,35))
    for (id, name, tok, terr, core) in [
        (1i64, "A", "tok_comp_a", 4i64, 3i64),
        (2, "B", "tok_comp_b", 1, 1),
    ] {
        insert_test_user(&state.pool, name, tok).await;
        sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(id)
        .bind(id)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut board = state.board.write();
        for (x, y, fid, is_core) in [
            (2usize, 2usize, 1u16, true),
            (3, 2, 1, true),
            (4, 2, 1, true),
            (34, 35, 1, false),
            (35, 35, 2, true),
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].set_core(is_core);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    }

    // 1. 提案 API: 409 + 地理条件メッセージ
    let prop_resp = propose_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4601))),
        State(state.clone()),
        auth_headers("tok_comp_a"),
        Json(CeasefireProposePayload {
            target_faction_id: 2,
            terms: vec![
                CeasefireTermInput::Cession {
                    from_faction_id: 1,
                    to_faction_id: 2,
                    spans: vec![[35, 34, 34]],
                },
                CeasefireTermInput::Protectorate {
                    suzerain_faction_id: 1,
                    protectorate_faction_id: 2,
                },
            ],
            counter_proposal_id: None,
        }),
    )
    .await;
    assert_eq!(prop_resp.status(), StatusCode::CONFLICT);
    let prop_body = String::from_utf8(
        axum::body::to_bytes(prop_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        prop_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected body: {prop_body}"
    );

    // 2. DB に既存提案を置いた場合の詳細 API と承認 API でも同じ理由で不可
    let terms_json = serialize_terms(&[
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[35, 34, 34]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([34, 35, 34, 35]),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ])
    .unwrap();
    let version = terms_version_token(&terms_json);
    let pid: i64 = sqlx::query_scalar(
        "INSERT INTO ceasefire_proposals(season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick, terms_json)
         VALUES (1, 1, 2, 1, '2026', 10, 20, ?) RETURNING id",
    )
    .bind(&terms_json)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let detail_resp = get_ceasefire_proposal(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 2], 4602))),
        State(state.clone()),
        auth_headers("tok_comp_b"),
        Path(pid),
    )
    .await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(detail_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail_json["can_accept"], serde_json::json!(false));
    let detail_str = detail_json.to_string();
    assert!(
        detail_str.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected detail: {detail_str}"
    );

    let accept_resp = respond_ceasefire(
        ConnectInfo(SocketAddr::from(([127, 0, 0, 3], 4603))),
        State(state.clone()),
        auth_headers("tok_comp_b"),
        Path(pid),
        Json(CeasefireRespondPayload {
            accept: true,
            expected_proposal_id: Some(pid),
            expected_terms_version: Some(version),
            terms_display_version: None,
        }),
    )
    .await;
    assert_eq!(accept_resp.status(), StatusCode::CONFLICT);
    let accept_body = String::from_utf8(
        axum::body::to_bytes(accept_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        accept_body.contains(PROTECTORATE_CONNECTIVITY_ERR),
        "unexpected accept body: {accept_body}"
    );
}

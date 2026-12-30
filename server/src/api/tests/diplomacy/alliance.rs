use super::*;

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
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: false, expected_terms_version: None }).await.status(), StatusCode::OK);
    let offers: i64 = sqlx::query_scalar("SELECT count(*) FROM war_offers")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(offers, 0);
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(run("tok_y", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Cancel { offer_id: 2 }).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn recovered_extinct_leader_cannot_negotiate_for_the_surviving_seat() {
    let (state, addr, _) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,2,"2026").await.unwrap();
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=1").execute(&state.pool).await.unwrap();
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    assert_eq!(run("tok_x", WarAction::Propose).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(run("tok_y", WarAction::Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_z", WarAction::Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(advance_ceasefires(&state, 30).await.len(), 1);
}

#[tokio::test]
async fn signed_wait_survives_loss_of_last_joint_battle_until_due() {
    let (state, addr, generation) = alliance_fixture().await;
    {
        let mut rules = state.game_rules.write();
        rules.ceasefire_proposal_ticks = 2;
        rules.ceasefire_grace_ticks = 1;
    }
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_truces VALUES(1,1,2,10,'2026')").execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,2,3,"2026").await.unwrap();
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    assert_eq!(run("tok_y", WarAction::Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", WarAction::Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(alliance_op(&state, addr, &generation, "tok_z", AllianceAction::Leave {
        alliance_id: 1, expected_member_id: Some(2),
    }).await.status(), StatusCode::OK);
    let count = || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM war_wait").fetch_one(&state.pool);
    assert_eq!(count().await.unwrap(), 1);
    assert_eq!(advance_ceasefires(&state, 3).await.len(), 1);
    assert_eq!(count().await.unwrap(), 0);
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=1 AND faction_b=2").execute(&mut *tx).await.unwrap();
    assert!(!crate::db::wars::resume_at_tick(&mut tx, 1, 1, 2, 10).await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(sqlx::query_as::<_, (i64,i64)>("SELECT faction_a,faction_b FROM diplomacy_wars")
        .fetch_all(&state.pool).await.unwrap(), vec![(2,3)]);
}

#[tokio::test]
async fn unsigned_late_wait_survives_until_truce_expiry() {
    let (state, addr, _) = alliance_fixture().await;
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(4,1,'D',4,4,'x')",
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(2,1,'防衛',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,2,2),(1,2,4)",
        "INSERT INTO diplomacy_truces VALUES(1,3,4,100,'2026')",
    ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    use WarAction::*;
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_z", Join { expected_immediate: Some(vec![2]), expected_waiting: Some(vec![4]) }).await.status(), StatusCode::OK);
    let waits = || sqlx::query_as::<_,(i64,i64)>("SELECT attacker,defender FROM war_wait").fetch_all(&state.pool);
    assert_eq!(waits().await.unwrap(), vec![(3,4)]);
    assert_eq!(advance_ceasefires(&state, 30).await.len(), 1);
    assert_eq!(waits().await.unwrap(), vec![(3,4)]);
    let mut tx = state.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=3 AND faction_b=4").execute(&mut *tx).await.unwrap();
    assert!(crate::db::wars::resume_at_tick(&mut tx, 1, 3, 4, 100).await.unwrap());
    tx.commit().await.unwrap();
    assert!(waits().await.unwrap().is_empty());
}

#[tokio::test]
async fn campaign_countdown_lists_only_signed_fronts() {
    let (state, addr, _) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    use WarAction::*;
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_z", Join { expected_immediate: Some(vec![2]), expected_waiting: Some(vec![]) }).await.status(), StatusCode::OK);
    let wars = crate::db::wars::list(&state.pool, 1).await.unwrap();
    assert!(wars[0]["effective_in"].is_null());
    assert_eq!(wars[0]["schedules"][0]["pairs"], serde_json::json!([[1,2]]));
    assert_eq!(advance_ceasefires(&state, 30).await.len(), 1);
    assert_eq!(sqlx::query_as::<_,(i64,i64)>("SELECT faction_a,faction_b FROM diplomacy_wars")
        .fetch_all(&state.pool).await.unwrap(), vec![(2,3)]);
}

#[tokio::test]
async fn replacement_front_needs_a_new_signature_and_effective_tick() {
    let (state, addr, generation) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,2,"2026").await.unwrap();
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    use WarAction::*;
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", Join { expected_immediate: Some(vec![2]), expected_waiting: Some(vec![]) }).await.status(), StatusCode::OK);
    assert_eq!(alliance_op(&state, addr, &generation, "tok_z", AllianceAction::Leave {
        alliance_id: 1, expected_member_id: Some(2),
    }).await.status(), StatusCode::OK);
    assert!(advance_ceasefires(&state, 1).await.is_empty());
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 2, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 2, accept: true, expected_terms_version: None }).await.status(), StatusCode::CONFLICT);
    assert!(advance_ceasefires(&state, 29).await.is_empty());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(), 2);
    assert_eq!(advance_ceasefires(&state, 1).await.len(), 1);
    assert_eq!(sqlx::query_as::<_,(i64,i64)>("SELECT faction_a,faction_b FROM diplomacy_wars")
        .fetch_all(&state.pool).await.unwrap(), vec![(2,3)]);
    assert!(advance_ceasefires(&state, 1).await.is_empty());
}

#[tokio::test]
async fn optional_join_without_request_follows_original_seat_after_declarer_leaves() {
    for rejoin in [false, true] {
        let (state, _, _) = alliance_fixture().await;
        let mut db = state.pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&mut *db).await.unwrap();
        let war = crate::db::wars::declare(&mut db,1,1,2,"2026").await.unwrap();
        if rejoin {
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=3").execute(&mut *db).await.unwrap();
            sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
                .execute(&mut *db).await.unwrap();
        }
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=1").execute(&mut *db).await.unwrap();
        assert_eq!(crate::db::wars::join_invited(&mut db,1,war,3,"2026").await.unwrap(), !rejoin);
    }
}

#[tokio::test]
async fn join_request_push_is_independent_of_ceasefire_for_unjoined_representative() {
    for request_first in [false, true] {
        let (state, addr, _) = alliance_fixture().await;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,2,"2026").await.unwrap();
        state.init_vapid_keys().await.unwrap();
        let mut queue = state.take_push_receiver().unwrap();
        for request in [request_first, !request_first] {
            let (token, action, title, kind, tag) = if request {
                ("tok_z", WarAction::RequestJoin { recipient: 1 }, "参戦要請", "war",
                    format!("campaign-join-1-{war}-1"))
            } else {
                ("tok_y", WarAction::ProposeTo { recipient: 1, terms: vec![] }, "一括停戦提案", "ceasefire",
                    format!("campaign-{war}"))
            };
            let result = change_campaign(ConnectInfo(addr), State(state.clone()), auth_headers(token),
                Path(war), Json(action)).await;
            assert_eq!(result.status(), StatusCode::OK);
            let job = queue.try_recv().unwrap();
            assert_eq!(job.user_ids, vec![1]);
            assert_eq!(job.payload.tag, tag);
            assert_eq!(job.payload.title, title);
            assert_eq!(job.payload.kind, kind);
            assert_eq!(job.payload.url, "/");
        }
        let history: Vec<String> = sqlx::query_scalar(
            "SELECT title FROM user_notifications WHERE user_id=1 AND title IN ('参戦要請','一括停戦提案') ORDER BY title",
        ).fetch_all(&state.pool).await.unwrap();
        assert_eq!(history, vec!["一括停戦提案","参戦要請"]);
        assert!(crate::db::wars::has_invitation(&state.pool,1,1,Some(war),None).await.unwrap());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM war_offers WHERE war_id=? AND recipient=1")
            .bind(war).fetch_one(&state.pool).await.unwrap(),1);
    }
}

#[tokio::test]
async fn merged_front_uses_parent_round_but_keeps_join_target_and_original_title() {
    let (state, _, _) = alliance_fixture().await;
    let mut db = state.pool.acquire().await.unwrap();
    sqlx::raw_sql("UPDATE factions SET name='A' WHERE id=1;
        UPDATE factions SET name='B' WHERE id=2;
        INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3);
        INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(4,1,'C',4,4,'x');")
        .execute(&mut *db).await.unwrap();
    let first = crate::db::wars::declare(&mut db,1,1,2,"2026").await.unwrap();
    sqlx::raw_sql("UPDATE factions SET name='改名後' WHERE id=1;
        INSERT INTO alliances VALUES(2,1,'BC',2);
        INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,2,2),(1,2,4);")
        .execute(&mut *db).await.unwrap();
    let child = crate::db::wars::declare(&mut db,1,1,4,"2027").await.unwrap();
    sqlx::query("UPDATE campaign_history SET round=2 WHERE war_id=-?")
        .bind(first).execute(&mut *db).await.unwrap();
    assert_eq!(crate::db::wars::campaign_title(&mut db,first).await.unwrap(),"A・B戦争");
    let expected = format!("第2次A対BC戦争（戦線#{child}）");
    assert_eq!(crate::db::wars::campaign_title(&mut db,child).await.unwrap(),expected);
    drop(db);
    let result = campaigns::change(&state, &auth_headers("tok_x"), 1, child,
        WarAction::RequestJoin { recipient:3 }, || 0).await.unwrap_or_else(|r| r);
    assert_eq!(result.status(),StatusCode::OK);
    for query in ["SELECT message FROM user_notifications WHERE title='参戦要請' AND user_id=3",
                  "SELECT summary FROM player_logs WHERE category='diplomacy' ORDER BY id DESC LIMIT 1"] {
        let text: String = sqlx::query_scalar(query).fetch_one(&state.pool).await.unwrap();
        assert!(text.contains(&expected), "{text}");
    }
}

#[tokio::test]
async fn join_request_cooldown_survives_restart_and_rolls_back_with_notice() {
    let (state, _, _) = alliance_fixture().await;
    for id in [4, 5] {
        let token = format!("tok_{id}");
        insert_test_user(&state.pool, &token, &token).await;
        sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
            VALUES(?1,1,?2,?1,?1,'x')").bind(id).bind(&token).execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE users SET faction_id=?1 WHERE id=?1").bind(id).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(?1,?1,'x')")
            .bind(id).execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,1,4)")
        .execute(&state.pool).await.unwrap();
    let pool = state.pool.clone();
    let war = crate::db::wars::declare(&mut *pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let old: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=2").fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE factions SET name='旧B' WHERE id=2").execute(&pool).await.unwrap();
    sqlx::query("UPDATE factions SET name=? WHERE id=5").bind(old).execute(&pool).await.unwrap();
    let other = crate::db::wars::declare(&mut *pool.acquire().await.unwrap(),1,1,5,"2026").await.unwrap();
    async fn send(s: &AppState, war: i64, uid: i64, recipient: i64, ms: i64) -> Response {
        let headers = auth_headers(if uid == 1 { "tok_x" } else { "tok_4" });
        campaigns::change(s, &headers, uid, war, WarAction::RequestJoin { recipient }, || ms)
            .await.unwrap_or_else(|r| r)
    }
    let counts = || sqlx::query_as::<_, (i64,i64)>(
        "SELECT (SELECT count(*) FROM user_notifications),(SELECT count(*) FROM player_logs)",
    ).fetch_one(&pool);
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    state.register_ws_user_sender(3, "tok_z".into(), tx);
    assert_eq!(send(&state, war, 1, 3, 0).await.status(), StatusCode::OK);
    let event: serde_json::Value = serde_json::from_slice(&rx.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(event["war_id"], war);
    let first = event["server_id"].as_i64().unwrap();
    drop(rx);
    assert_eq!(send(&state, other, 1, 3, 0).await.status(), StatusCode::OK);
    crate::db::mark_user_notifications_read(&mut *pool.acquire().await.unwrap(),1,3,false,&[first]).await.unwrap();
    let (rows, _) = crate::db::list_user_notifications(&pool,1,3,10).await.unwrap();
    assert_eq!(rows[0].message, rows[1].message);
    assert_eq!(rows[1].id, first);
    assert!(rows[1].read && !rows[0].read);
    assert_eq!(send(&state, war, 1, 4, 0).await.status(), StatusCode::OK);
    assert!(crate::db::wars::join_invited(&mut *pool.acquire().await.unwrap(),1,war,4,"2026").await.unwrap());
    drop(state);
    let state = AppState::new(test_config(), pool.clone(), Board::from_terrain(100,100,&vec![1;10000]),
        MapGenParams::default_with_seed(1),1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let before = counts().await.unwrap();
    let retry = send(&state, war, 4, 3, 30_000).await;
    assert_eq!(retry.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(retry.into_body(),4096).await.unwrap(),
    ).unwrap();
    assert_eq!(body["code"], "join_request_cooldown");
    assert_eq!(body["retry_after_ms"], 270_000);
    assert_eq!(counts().await.unwrap(), before);
    sqlx::query("CREATE TRIGGER fail_request BEFORE INSERT ON user_notifications
        BEGIN SELECT RAISE(ABORT,'test'); END").execute(&pool).await.unwrap();
    assert_eq!(send(&state, war, 4, 3, 300_000).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(counts().await.unwrap(), before);
    sqlx::query("DROP TRIGGER fail_request").execute(&pool).await.unwrap();
    assert_eq!(send(&state, war, 4, 3, 300_000).await.status(), StatusCode::OK);
    assert_eq!(counts().await.unwrap(), (before.0+1, before.1+1));
    sqlx::query("DELETE FROM diplomacy_wars WHERE war_id=?").bind(war).execute(&pool).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM war_members WHERE war_id=?")
        .bind(war).fetch_one(&pool).await.unwrap(), 0);
    assert_eq!(send(&state, war, 4, 3, 310_000).await.status(), StatusCode::CONFLICT);
    // 新シーズンでは旧シーズンの戦役を指定できない。
    let next = AppState::new(test_config(), pool.clone(), Board::from_terrain(100,100,&vec![1;10000]),
        MapGenParams::default_with_seed(1),2);
    *next.phase_override.write() = Some(SeasonPhase::Active);
    assert!(!send(&next, other, 1, 3, 310_000).await.status().is_success());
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
    let run = |token: &str, action| {
        let ip = match token {
            "tok_x" => "192.0.2.31:3210",
            "tok_y" => "192.0.2.32:3210",
            "tok_z" => "192.0.2.33:3210",
            _ => unreachable!(),
        };
        change_campaign(ConnectInfo(ip.parse().unwrap()), State(state.clone()),
            auth_headers(token), Path(war), Json(action))
    };
    use WarAction::*;
    let vice = insert_test_user(&state.pool, "ally_vice", "tok_ally_vice").await;
    let member = insert_test_user(&state.pool, "ally_member", "tok_ally_member").await;
    for (user, officer) in [(vice, true), (member, false)] {
        sqlx::query("UPDATE users SET faction_id=3 WHERE id=?")
            .bind(user).execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(3,?,?,'2026')")
            .bind(user).bind(officer).execute(&state.pool).await.unwrap();
    }
    let snapshot = || sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
        "SELECT u.id,u.ap,f.protection_remaining_ticks,
         (SELECT count(*) FROM diplomacy_wars),(SELECT count(*) FROM war_wait)
         FROM users u JOIN factions f ON f.id=u.faction_id ORDER BY u.id",
    ).fetch_all(&state.pool);
    let before = snapshot().await.unwrap();
    let request = || RequestJoin { recipient: 3 };
    assert_eq!(run("tok_y", request()).await.status(), StatusCode::CONFLICT);
    assert_eq!(run("tok_x", request()).await.status(), StatusCode::OK);
    let retry = run("tok_x", request()).await;
    assert_eq!(retry.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(retry.into_body(), 4096).await.unwrap(),
    ).unwrap();
    assert!(body["error"].as_str().unwrap().contains("この同盟国には要請済み"));
    assert_eq!(snapshot().await.unwrap(), before);
    let notified: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM user_notifications WHERE title='参戦要請' ORDER BY user_id",
    ).fetch_all(&state.pool).await.unwrap();
    assert_eq!(notified, vec![3, vice]);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT joined FROM war_members WHERE war_id=? AND fid=3")
        .bind(war).fetch_one(&state.pool).await.unwrap(), 0);
    for (expected_immediate, expected_waiting) in [
        (None, None), (Some(vec![2]), None), (None, Some(vec![])), (Some(vec![]), Some(vec![2])),
    ] {
        let response = change_campaign(
            ConnectInfo("192.0.2.33:3210".parse().unwrap()), State(state.clone()),
            auth_headers("tok_z"), Path(war), Json(Join { expected_immediate, expected_waiting }),
        ).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(), 1);
    }
    assert_eq!(run("tok_z", Join { expected_immediate: Some(vec![2]), expected_waiting: Some(vec![]) }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", request()).await.status(), StatusCode::CONFLICT);
    assert_eq!(run("tok_z", Propose).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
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
    let mut events = state.broadcast_tx.subscribe();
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
    let mut changes = Vec::new();
    while let Ok(frame) = events.try_recv() {
        if let Ok(event) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
            if event["type"] == "alliance_changed" {
                changes.push(event["scope_changed"].as_bool().unwrap_or(true));
            }
        }
    }
    assert_eq!(changes, [true, false, false]);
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
    assert!(run("tok_x", Transfer { alliance_id: 1, faction_id: 2, expected_member_id: None, expected_target_member_id: None }).await.status().is_success());
    assert_eq!(run("tok_x", Update { alliance_id: 1, name: Some("旧".into()), color_id: Some(3), expected_name: None, expected_color_id: None }).await.status(), StatusCode::FORBIDDEN);
    assert!(run("tok_y", Update { alliance_id: 1, name: Some("新".into()), color_id: Some(4), expected_name: None, expected_color_id: None }).await.status().is_success());
    let list = alliances::list(&state.pool, 1).await.unwrap();
    assert_eq!(list[0], serde_json::json!({"id":1,"name":"新","color_id":4,"members":[2,1],"member_seats":[2,1]}));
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
    assert!(run("tok_y", Leave { alliance_id: 1, expected_member_id: None }).await.status().is_success());
    assert!(run("tok_x", Create { name: "解散用".into(), color_id: 2 }).await.status().is_success());
    assert!(run("tok_x", Disband { alliance_id: 2, expected_member_id: Some(2) }).await.status().is_success());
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
    assert_eq!(run("tok_y",Disband{alliance_id:1,expected_member_id:Some(2)}).await.status(),StatusCode::FORBIDDEN);
    assert!(run("tok_x",Leave{alliance_id:1,expected_member_id:None}).await.status().is_success());
    assert!(run("tok_y",Disband{alliance_id:1,expected_member_id:Some(2)}).await.status().is_success());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM user_notifications WHERE title IN ('盟主交代','同盟解散') AND user_id=2")
        .fetch_one(&state.pool).await.unwrap(), 2);
    assert!(alliances::list(&state.pool,1).await.unwrap().is_empty());
}

#[tokio::test]
async fn losing_joint_encirclement_clears_only_untracked_isolation_before_next_tick() {
    use AllianceAction::*;
    for (token, action, enabled) in [
        ("tok_z", Leave { alliance_id: 1, expected_member_id: Some(2) }, false),
        ("tok_x", Remove { alliance_id: 1, faction_id: 3, expected_member_id: Some(1), expected_target_member_id: Some(2) }, false),
        ("tok_x", Disband { alliance_id: 1, expected_member_id: Some(1) }, false),
        ("tok_z", Leave { alliance_id: 1, expected_member_id: Some(2) }, true),
    ] {
        let (state, addr, generation) = alliance_fixture().await;
        state.game_rules.write().encirclement_capture_ticks = 10;
        state.game_rules.write().supply_cut_abandon_ticks = if enabled { 10 } else { 0 };
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&state.pool).await.unwrap();
        crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,2,1,"2026").await.unwrap();
        {
            let mut board = state.board.write();
            for i in [505,506,507,605,606,607,705,706,707] {
                board.cells[i].faction_id = if i == 606 { 2 } else if i == 607 { 3 } else { 1 };
                board.cells[i].layers = 1;
                board.cells[i].color_id = board.cells[i].faction_id as u8;
            }
            let chunks: Vec<_> = (0..board.total_chunks).collect();
            board.mark_index_dirty_ids(&chunks);
            board.cell_encirclement.insert(606, crate::board::CellEncirclement { owner_faction_id: 2, ticks: 9 });
        }
        sqlx::query("UPDATE factions SET territory_count=CASE WHEN id=1 THEN 8 ELSE 2 END, initial_core_used=100")
            .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,606,2,9)")
            .execute(&state.pool).await.unwrap();
        assert_eq!(alliance_op(&state, addr, &generation, token, action).await.status(), StatusCode::OK);
        let ticks = sqlx::query_scalar::<_, u8>("SELECT ticks FROM cell_encirclement WHERE cell_idx=606")
            .fetch_optional(&state.pool).await.unwrap();
        assert_eq!(ticks, enabled.then_some(9));
        assert_eq!(state.board.read().cell_encirclement.get(&606).map(|e| e.ticks), ticks);
        if enabled { continue; }
        let offer = propose_cession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_z"),
            Json(CessionProposePayload {
                target_faction_id: 1, mode: "partial".into(), spans: vec![[6,7,7]], expected_core_count: None,
            })).await;
        assert_eq!(offer.status(), StatusCode::OK);
        let accepted = respond_cession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
            Path(1), Json(CessionRespondPayload {
                accept: true, expire_if_empty: false, confirmation_token: None, accepted_debt_floor: None,
            })).await;
        assert_eq!(accepted.status(), StatusCode::OK);
        assert_eq!(state.board.read().cells[607].faction_id, 1);
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(state.board.read().cells[606].faction_id, 2);
        assert_eq!(state.board.read().cell_encirclement.get(&606).map(|e| e.ticks), Some(1));
        assert_eq!(sqlx::query_scalar::<_,u8>("SELECT ticks FROM cell_encirclement WHERE cell_idx=606")
            .fetch_one(&state.pool).await.unwrap(), 1);
    }
}

#[tokio::test]
async fn disband_requires_the_confirmed_leader_seat_after_rejoining() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let op = |token, action| alliance_op(&state, addr, &generation, token, action);
    state.game_rules.write().alliance_max_members = 3;
    for (token, action) in [
        ("tok_y", Apply { alliance_id: 1 }),
        ("tok_x", Review { request_id: 1, approve: true }),
        ("tok_x", Leave { alliance_id: 1, expected_member_id: Some(1) }),
        ("tok_z", Apply { alliance_id: 1 }),
        ("tok_y", Review { request_id: 2, approve: true }),
    ] { assert_eq!(op(token, action).await.status(), StatusCode::OK); }
    sqlx::query("DELETE FROM alliance_cooldowns WHERE faction_id=1").execute(&state.pool).await.unwrap();
    state.alliance_mutation_limiter.clear();
    for (token, action) in [
        ("tok_x", Apply { alliance_id: 1 }),
        ("tok_y", Review { request_id: 3, approve: true }),
        ("tok_y", Transfer { alliance_id: 1, faction_id: 1, expected_member_id: Some(2), expected_target_member_id: Some(4) }),
    ] { assert_eq!(op(token, action).await.status(), StatusCode::OK); }
    let before = alliances::list(&state.pool, 1).await.unwrap();
    // 正しい現役席では解散時に消えるデータも、古い確認では残る。
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(4,1,'D',4,4,'x'),(5,1,'E',5,5,'x')",
        "INSERT INTO alliance_invites(season_id,alliance_id,faction_id) VALUES(1,1,4)",
        "INSERT INTO alliance_requests(season_id,alliance_id,faction_id) VALUES(1,1,5)",
    ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
    let effects = || sqlx::query_as::<_, (i64,i64,i64,i64)>(
        "SELECT (SELECT id FROM alliance_invites WHERE faction_id=4),
                (SELECT id FROM alliance_requests WHERE faction_id=5),
                (SELECT count(*) FROM player_logs),(SELECT count(*) FROM user_notifications)"
    ).fetch_one(&state.pool);
    let initial = effects().await.unwrap();
    for expected_member_id in [None, Some(1)] {
        assert_eq!(op("tok_x", Disband { alliance_id: 1, expected_member_id }).await.status(), StatusCode::CONFLICT);
        assert_eq!(alliances::list(&state.pool, 1).await.unwrap(), before);
        assert_eq!(effects().await.unwrap(), initial);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM alliance_cooldowns")
            .fetch_one(&state.pool).await.unwrap(), 0);
    }
    assert_eq!(op("tok_x", Disband { alliance_id: 1, expected_member_id: Some(4) }).await.status(), StatusCode::OK);
    assert!(alliances::list(&state.pool, 1).await.unwrap().is_empty());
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
    assert_eq!(run("tok_x", Transfer { alliance_id: 1, faction_id: 3, expected_member_id: None, expected_target_member_id: None }).await.status(), StatusCode::OK);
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
async fn late_allies_frozen_board_resumes_once() {
    for same in [true,false] {
        let (state, _, _) = alliance_fixture().await;
        crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,1,"2026").await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2)")
            .execute(&state.pool).await.unwrap();
        *state.phase_override.write()=Some(SeasonPhase::Frozen);
        *state.pending_alliance_sync.write()=Some((1,state.map_generation.load(Ordering::Acquire)));
        if !same { state.map_generation.fetch_add(1,Ordering::SeqCst); }
        assert_eq!(crate::db::wars::load_pairs(&state.pool,1).await.unwrap().len(),1);
        for phase in [SeasonPhase::Active,SeasonPhase::Frozen,SeasonPhase::Active] {
            let result=crate::api::apply_phase_override_change_with_clock(&state,Some(phase),chrono::Utc::now).await.unwrap();
            assert_eq!(result,phase);
            assert_eq!(crate::db::wars::load_pairs(&state.pool,1).await.unwrap().len(),if same {2} else {1});
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM timelapse_events WHERE kind='war_joined'")
                .fetch_one(&state.pool).await.unwrap(),i64::from(same));
        }
    }
}

#[tokio::test]
async fn late_allies_supply_recovery_is_atomic() {
    for (port, wait, rollback) in [(true,false,false),(false,false,false),(true,true,false),(true,false,true)] {
        let (state, _, _) = alliance_fixture().await;
        state.game_rules.write().supply_cut_abandon_ticks = 10;
        crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,1,"2026").await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2)")
            .execute(&state.pool).await.unwrap();
        if wait {
            sqlx::query("INSERT INTO diplomacy_truces VALUES(1,2,3,10,'2026')").execute(&state.pool).await.unwrap();
        }
        {
            let mut b = state.board.write();
            for i in [505,506,507,605,606,607,705,706,707,406] {
                let fid = if i==606 {2} else if i==406 {1} else {3};
                b.cells[i].faction_id=fid;
                b.cells[i].color_id=fid as u8;
                b.cells[i].layers=1;
                b.cells[i].set_core(i==406 && port);
            }
            b.cells[506]=Default::default();
            b.cells[506].terrain=0;
            b.clear_terrain_topology();
            let chunks: Vec<_> = (0..b.total_chunks).collect();
            b.mark_index_dirty_ids(&chunks);
            b.cell_encirclement.insert(606,crate::board::CellEncirclement { owner_faction_id:2,ticks:9 });
        }
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,606,2,9)")
            .execute(&state.pool).await.unwrap();
        let mut tx=state.pool.begin().await.unwrap();
        let (plan,_)=alliances::reconcile_alliance_wars(&state,&mut tx,1,state.current_tick_number()).await.unwrap();
        assert_eq!(state.board.read().cell_encirclement[&606].ticks,9);
        if rollback { tx.rollback().await.unwrap(); } else {
            tx.commit().await.unwrap();
            alliances::publish_alliance_supply(&state,plan);
        }
        let expected=(!port || wait || rollback).then_some(9);
        assert_eq!(state.board.read().cell_encirclement.get(&606).map(|e|e.ticks),expected);
        assert_eq!(sqlx::query_scalar::<_,u8>("SELECT ticks FROM cell_encirclement WHERE cell_idx=606")
            .fetch_optional(&state.pool).await.unwrap(),expected);
    }
}

#[tokio::test]
async fn late_allies_solo_support_keeps_original_representative() {
    use crate::db::support;
    let (state, addr, generation) = alliance_fixture().await;
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,2,3,"2026").await.unwrap();
    let run = |t, action| alliance_op(&state, addr, &generation, t, action);
    assert!(support::for_action(&state.pool,1,2,3).await.unwrap().is_none());
    assert_eq!(run("tok_y", AllianceAction::Apply { alliance_id:1 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", AllianceAction::Review { request_id:1, approve:true }).await.status(), StatusCode::OK);
    assert!(support::for_action(&state.pool,1,2,3).await.unwrap().is_none());
    let res = change_campaign(ConnectInfo("192.0.2.33:3210".parse().unwrap()), State(state.clone()),
        auth_headers("tok_x"), Path(war), Json(WarAction::Join {
            expected_immediate:Some(vec![3]), expected_waiting:Some(vec![]),
        })).await;
    assert_eq!(res.status(),StatusCode::OK);
    let all = support::load(&state.pool,1,&Default::default()).await.unwrap();
    for fid in [1,2] {
        assert!(support::for_action(&state.pool,1,fid,3).await.unwrap().unwrap().contains(&(3-fid)));
        assert_eq!(&*all[&(fid,3)], &[1,2]);
        let local = support::for_faction(&state.pool,1,fid).await.unwrap();
        assert!(local[&(fid,3)].contains(&(3-fid)));
    }
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT representative FROM war_roster WHERE fid=2")
        .fetch_one(&state.pool).await.unwrap(),2);
    sqlx::query("DELETE FROM alliance_members WHERE faction_id=1").execute(&state.pool).await.unwrap();
    assert!(support::for_action(&state.pool,1,2,3).await.unwrap().is_none());
}

#[tokio::test]
async fn late_allies_wait_invalidates_only_unsigned_offer() {
    use WarAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,1,"2026").await.unwrap();
    let op = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    assert_eq!(op("tok_z", Propose).await.status(), StatusCode::OK);
    sqlx::query("INSERT INTO diplomacy_truces VALUES(1,2,3,5,'2026')").execute(&state.pool).await.unwrap();
    let run = |t, action| alliance_op(&state, addr, &generation, t, action);
    assert_eq!(run("tok_y", AllianceAction::Apply { alliance_id:1 }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_x", AllianceAction::Review { request_id:1, approve:true }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", Respond { offer_id:1, accept:true, expected_terms_version: None }).await.status(), StatusCode::CONFLICT);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM war_wait").fetch_one(&state.pool).await.unwrap(),1);
    assert_eq!(op("tok_z", Propose).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", Respond { offer_id:2, accept:true, expected_terms_version: None }).await.status(), StatusCode::OK);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM signed_schedule_pairs").fetch_one(&state.pool).await.unwrap(),2);
}

#[tokio::test]
async fn late_allies_approval_updates_cached_campaign_and_defends_against_solo() {
    use AllianceAction::*;
    for attacking in [true, false] {
        let (state, addr, generation) = alliance_fixture().await;
        let (a, b) = if attacking { (1, 3) } else { (3, 1) };
        let war = crate::db::wars::declare(
            &mut *state.pool.acquire().await.unwrap(), 1, a, b, &crate::db::now_rfc3339(),
        ).await.unwrap();
        let read = || async {
            let response = get_diplomacy(ConnectInfo(addr), State(state.clone()), HeaderMap::new()).await;
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        };
        assert_eq!(read().await["campaigns"][0]["members"].as_array().unwrap().len(), 2);
        let run = |t, action| alliance_op(&state, addr, &generation, t, action);
        assert_eq!(run("tok_y", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
        assert_eq!(run("tok_x", Review { request_id: 1, approve: true }).await.status(), StatusCode::OK);
        let data = read().await;
        let members = data["campaigns"][0]["members"].as_array().unwrap();
        let late = members.iter().find(|m| m["id"] == 2).unwrap();
        assert_eq!(late["joined"], i64::from(!attacking));
        assert_eq!(data["wars"].as_array().unwrap().len(), if attacking { 1 } else { 2 });
        assert_eq!(crate::db::wars::has_invitation(&state.pool, 1, 2, Some(war), Some(3)).await.unwrap(), attacking);
    }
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
        ("INSERT INTO alliance_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,2,3)", "DELETE FROM alliance_cooldowns", StatusCode::CONFLICT),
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
    assert_eq!(run("tok_x", Disband { alliance_id: 1, expected_member_id: Some(1) }).await.status(), StatusCode::OK);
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
            Json(AllianceAction::Leave { alliance_id: sh_aid, expected_member_id: None }),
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
        state.init_vapid_keys().await.unwrap();
        let mut queue = state.take_push_receiver().unwrap();
        let target: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id=3")
            .fetch_one(&state.pool).await.unwrap();
        let (tx, mut ws) = tokio::sync::mpsc::channel(16);
        state.register_ws_user_sender(target, format!("tok_lsw_{join_attackers_alliance}_3"), tx);
        let held = if join_attackers_alliance {
            Some(state.push_tx.try_reserve_many(state.push_tx.max_capacity()).unwrap())
        } else { None };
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
        let mut notice = None;
        while let Ok(frame) = ws.try_recv() {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if value["type"] == "alliance_invited" { notice = Some(value); }
            }
        }
        assert_eq!(notice.unwrap()["push_queued"], !join_attackers_alliance);
        if join_attackers_alliance { assert!(queue.try_recv().is_err()); }
        else { assert_eq!(queue.try_recv().unwrap().user_ids, vec![target]); }
        drop(held);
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
async fn campaign_ceasefire_only_ends_consenting_representatives() {
    use WarAction::*;
    let (state, addr, _) = alliance_fixture().await;
    insert_test_user(&state.pool, "ally", "ally").await;
    let created = create_faction(ConnectInfo(addr), State(state.clone()), auth_headers("ally"),
        Json(CreateFactionPayload { name: "ally".into(), color_id: 4, x: Some(1), y: Some(4), expected_ap_cost: None })).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let war = {
        let mut db = state.pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)").execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')").execute(&mut *db).await.unwrap();
        crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap()
    };
    let run = |token: &str, action| change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
    );
    assert_eq!(run("tok_x", Propose).await.status(), StatusCode::CONFLICT);
    assert_eq!(run("tok_x", ProposeTo { recipient: 2, terms: vec![] }).await.status(), StatusCode::OK);
    assert_eq!(run("tok_y", Respond { offer_id: 1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);
    sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=7 WHERE faction_b=3").execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let rows: Vec<(i64,i64)> = sqlx::query_as("SELECT faction_b,faction_a_captures FROM diplomacy_wars WHERE war_id=?")
        .bind(war).fetch_all(&state.pool).await.unwrap();
    assert_eq!(rows, vec![(3,7)]);
    assert!(crate::db::wars::has_invitation(&state.pool,1,4,Some(war),Some(3)).await.unwrap());
    assert!(!crate::db::wars::has_invitation(&state.pool,1,4,Some(war),Some(2)).await.unwrap());
    assert_eq!(run("ally", Join { expected_immediate: Some(vec![3]), expected_waiting: Some(vec![]) }).await.status(), StatusCode::OK);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT faction_a FROM diplomacy_wars WHERE faction_b=4").fetch_all(&state.pool).await.unwrap(),vec![3]);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_truces WHERE faction_a=1 AND faction_b=2").fetch_one(&state.pool).await.unwrap(),1);
    assert_eq!(run("tok_z", Propose).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn alliance_invite_rechecks_protectorate_before_creating_notice() {
    let (state, addr, generation) = alliance_fixture().await;
    let invite = |faction_id| {
        alliance_op(
            &state,
            addr,
            &generation,
            "tok_x",
            AllianceAction::Invite {
                alliance_id: 1,
                faction_id,
            },
        )
    };
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,1,2,'2026')")
        .execute(&state.pool).await.unwrap();
    assert_eq!(invite(2).await.status(), StatusCode::CONFLICT);
    for (n, fid) in [(0, 3), (1, 2), (2, 0)] {
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM alliance_invites),
            (SELECT COUNT(*) FROM user_notifications WHERE title='同盟招待')",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(counts, (n, n));
        if fid == 2 {
            sqlx::query("DELETE FROM protectorates")
                .execute(&state.pool)
                .await
                .unwrap();
        }
        if fid != 0 {
            assert_eq!(invite(fid).await.status(), StatusCode::OK);
        }
    }
}

#[tokio::test]
async fn campaign_ceasefire_expiry_keeps_deadline_set_at_expiration() {
    let (state, addr, _) = alliance_fixture().await;
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(), 1, 1, 2, "2026").await.unwrap();
    let propose = || change_campaign(ConnectInfo(addr), State(state.clone()), auth_headers("tok_x"),
        Path(war), Json(WarAction::Propose));
    assert_eq!(propose().await.status(), StatusCode::OK);
    state.game_rules.write().ceasefire_expiry_cooldown_ticks = 2;
    advance_ceasefires(&state, 20).await;
    for limit in [1, 0, 5] {
        state.game_rules.write().ceasefire_expiry_cooldown_ticks = limit;
        assert_eq!(propose().await.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    advance_ceasefires(&state, 2).await;
    assert_eq!(propose().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn campaign_ceasefire_independent_offers_and_schedules() {
    use WarAction::*;
    let (state,addr,_) = alliance_fixture().await;
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')")
        .execute(&state.pool).await.unwrap();
    let war=crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let run = |token: &str, action| change_campaign(ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action));
    for token in ["tok_y","tok_z"] {
        assert_eq!(run(token,Propose).await.status(),StatusCode::OK);
    }
    for offer_id in 1..=2 {
        assert_eq!(run("tok_x",Respond{offer_id,accept:true, expected_terms_version: None }).await.status(),StatusCode::OK);
        let list=crate::db::wars::list(&state.pool,1).await.unwrap();
        assert_eq!(list[0]["schedules"].as_array().unwrap().len(),offer_id as usize);
        assert_eq!(list[0]["offers"].as_array().unwrap().len(),2-offer_id as usize);
    }
    sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_truces").fetch_one(&state.pool).await.unwrap(),2);
}

#[tokio::test]
async fn campaign_ceasefire_new_leader_signature_survives_transfer() {
    let (state,addr,generation)=alliance_fixture().await;
    let war=crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let op=|t,a| alliance_op(&state,addr,&generation,t,a);
    for (token,action) in [
        ("tok_z",AllianceAction::Apply{alliance_id:1}),
        ("tok_x",AllianceAction::Review{request_id:1,approve:true}),
        ("tok_x",AllianceAction::Transfer{alliance_id:1,faction_id:3,expected_member_id:None,expected_target_member_id:None}),
    ] { assert_eq!(op(token,action).await.status(),StatusCode::OK); }
    let run=|token:&str,action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers(token),Path(war),Json(action));
    assert_eq!(run("tok_z",WarAction::Propose).await.status(),StatusCode::OK);
    assert_eq!(run("tok_y",WarAction::Respond{offer_id:1,accept:true, expected_terms_version: None }).await.status(),StatusCode::OK);
    assert_eq!(op("tok_z",AllianceAction::Transfer{alliance_id:1,faction_id:1,expected_member_id:None,expected_target_member_id:None}).await.status(),StatusCode::OK);
    assert_eq!(run("tok_x",WarAction::Propose).await.status(),StatusCode::CONFLICT);
    sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_truces WHERE faction_a=1 AND faction_b=2").fetch_one(&state.pool).await.unwrap(),1);
}

#[tokio::test]
async fn stale_alliance_seat_ids_reject_remove_transfer_and_leave_with_conflict() {
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    // Z(3) を同盟1に加盟させる -> 旧席ID取得
    assert_eq!(op("tok_z", AllianceAction::Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", AllianceAction::Review { request_id: 1, approve: true }).await.status(), StatusCode::OK);
    let old_x_seat: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=1")
        .fetch_one(&state.pool).await.unwrap();
    let old_z_seat: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=3")
        .fetch_one(&state.pool).await.unwrap();

    // Z を除名 -> 再招待 -> 再加盟して新席IDを発行
    assert_eq!(
        op("tok_x", AllianceAction::Remove {
            alliance_id: 1, faction_id: 3,
            expected_member_id: Some(old_x_seat), expected_target_member_id: Some(old_z_seat),
        }).await.status(),
        StatusCode::OK
    );
    assert_eq!(op("tok_x", AllianceAction::Invite { alliance_id: 1, faction_id: 3 }).await.status(), StatusCode::OK);
    let invite_id: i64 = sqlx::query_scalar("SELECT id FROM alliance_invites WHERE alliance_id=1 AND faction_id=3")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_z", AllianceAction::Respond { invite_id, accept: true }).await.status(), StatusCode::OK);
    let new_z_seat: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=3")
        .fetch_one(&state.pool).await.unwrap();
    assert_ne!(old_z_seat, new_z_seat);

    // 古い席IDでの除名・委譲・自主脱退はすべて 409 で拒否され、新席・通知・ログ・クールダウンを変えない
    state.alliance_mutation_limiter.clear();
    let before_notifs: i64 = sqlx::query_scalar("SELECT count(*) FROM user_notifications").fetch_one(&state.pool).await.unwrap();
    let before_logs: i64 = sqlx::query_scalar("SELECT count(*) FROM player_logs").fetch_one(&state.pool).await.unwrap();
    assert_eq!(
        op("tok_x", AllianceAction::Remove {
            alliance_id: 1, faction_id: 3,
            expected_member_id: Some(old_x_seat), expected_target_member_id: Some(old_z_seat),
        }).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        op("tok_x", AllianceAction::Transfer {
            alliance_id: 1, faction_id: 3,
            expected_member_id: Some(old_x_seat), expected_target_member_id: Some(old_z_seat),
        }).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        op("tok_z", AllianceAction::Leave {
            alliance_id: 1, expected_member_id: Some(old_z_seat),
        }).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=3")
            .fetch_one(&state.pool).await.unwrap(),
        new_z_seat
    );
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_notifications").fetch_one(&state.pool).await.unwrap(), before_notifs);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM player_logs").fetch_one(&state.pool).await.unwrap(), before_logs);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_cooldowns WHERE faction_id=3").fetch_one(&state.pool).await.unwrap(), 0);

    // 新しい席IDでの正常操作は成功する
    state.alliance_mutation_limiter.clear();
    assert_eq!(
        op("tok_x", AllianceAction::Transfer {
            alliance_id: 1, faction_id: 3,
            expected_member_id: Some(old_x_seat), expected_target_member_id: Some(new_z_seat),
        }).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn last_live_member_exit_clears_old_invites_and_requests() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    insert_test_user(&state.pool, "tok_a", "tok_a").await;
    assert_eq!(create_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_a"),
        Json(CreateFactionPayload { name: "tok_a".into(), color_id: 4, x: Some(0), y: Some(4), expected_ap_cost: None })
    ).await.status(), StatusCode::CREATED);
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=1").execute(&state.pool).await.unwrap();
    assert_eq!(op("tok_a", Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_z", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_a", Leave { alliance_id: 1, expected_member_id: Some(2) }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_y", Respond { invite_id: 1, accept: true }).await.status(), StatusCode::CONFLICT);
    assert_eq!(op("tok_y", Create { name: "次".into(), color_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_z", Apply { alliance_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM user_notifications WHERE title='同盟招待'")
        .fetch_one(&state.pool).await.unwrap(), 1);
}

#[tokio::test]
async fn extinct_seats_cannot_revive_alliance_or_block_withdrawal() {
    use AllianceAction::*;
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    assert_eq!(op("tok_x", Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_z", Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=1").execute(&state.pool).await.unwrap();
    assert_eq!(op("tok_y", Respond { invite_id: 1, accept: true }).await.status(), StatusCode::CONFLICT);
    assert_eq!(op("tok_z", Withdraw { request_id: 1 }).await.status(), StatusCode::OK);
    assert!(alliances::list(&state.pool, 1).await.unwrap().is_empty());
    assert_eq!(op("tok_y", Create { name: "次".into(), color_id: 2 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_z", Apply { alliance_id: 2 }).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn extinct_former_leader_is_excluded_from_leadership_requests_and_capacity() {
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    // 勢力4(A)を同盟1へ加盟させ、上限2に設定
    insert_test_user(&state.pool, "tok_a", "tok_a").await;
    let created = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_a"),
        Json(CreateFactionPayload { name: "tok_a".into(), color_id: 4, x: Some(0), y: Some(4), expected_ap_cost: None }),
    ).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let mut rules = state.current_game_rules();
    rules.alliance_max_members = 2;
    *state.game_rules.write() = rules;
    assert_eq!(op("tok_a", AllianceAction::Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", AllianceAction::Review { request_id: 1, approve: true }).await.status(), StatusCode::OK);

    // 復旧を模擬: 旧盟主 X(1) が滅亡確定 (is_extinct = 1)、生存加盟 A(4)、定員 2
    sqlx::query("UPDATE factions SET is_extinct = 1 WHERE id = 1").execute(&state.pool).await.unwrap();

    // 表示上も A(4) が盟主で、申請 B(3) の初回 Tick 前でも A が申請を受けて承認でき、X には通知されず定員も一致する
    let list = alliances::list(&state.pool, 1).await.unwrap();
    assert_eq!(list[0]["members"], serde_json::json!([4]));
    assert_eq!(op("tok_z", AllianceAction::Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    let mut db = state.pool.acquire().await.unwrap();
    let visible = alliances::visible_requests(&mut db, 1, 4).await.unwrap();
    drop(db);
    assert_eq!(visible.len(), 1);
    let req_id = visible[0]["id"].as_i64().unwrap();
    let x_notifs_before: i64 = sqlx::query_scalar("SELECT count(*) FROM user_notifications WHERE user_id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_a", AllianceAction::Review { request_id: req_id, approve: true }).await.status(), StatusCode::OK);
    let x_notifs_after: i64 = sqlx::query_scalar("SELECT count(*) FROM user_notifications WHERE user_id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(x_notifs_before, x_notifs_after);
}

#[tokio::test]
async fn invite_rejects_protectorate_war_conflicts_without_consuming_slot_or_notice() {
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    // 勢力4 を追加し、Z(3) の保護国にする。同盟1(X=1) と 4 が交戦中（方向1）
    insert_test_user(&state.pool, "tok_p", "tok_p").await;
    let created = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_p"),
        Json(CreateFactionPayload { name: "tok_p".into(), color_id: 4, x: Some(0), y: Some(4), expected_ap_cost: None }),
    ).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,4,'2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at) VALUES(1,1,4,1,'2026')")
        .execute(&state.pool).await.unwrap();
    let notifs_before: i64 = sqlx::query_scalar("SELECT count(*) FROM user_notifications").fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_x", AllianceAction::Invite { alliance_id: 1, faction_id: 3 }).await.status(), StatusCode::CONFLICT);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_invites").fetch_one(&state.pool).await.unwrap(), 0);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_notifications").fetch_one(&state.pool).await.unwrap(), notifs_before);

    // 停戦で合法になれば招待できる
    sqlx::query("DELETE FROM diplomacy_wars").execute(&state.pool).await.unwrap();
    assert_eq!(op("tok_x", AllianceAction::Invite { alliance_id: 1, faction_id: 3 }).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn campaign_ceasefire_fixed_per_schedule_when_signer_switches_alliance() {
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);
    // 追加勢力: P(4: 保護国), S(5: Yの宗主国盟主), N(6: 後からY→Xへ移る署名者)
    for (tok, x, y, col) in [("tok_p", 0, 4, 4), ("tok_s", 1, 4, 5), ("tok_n", 2, 4, 6)] {
        insert_test_user(&state.pool, tok, tok).await;
        let r = create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers(tok),
            Json(CreateFactionPayload { name: tok.into(), color_id: col, x: Some(x), y: Some(y), expected_ap_cost: None }),
        ).await;
        assert_eq!(r.status(), StatusCode::CREATED);
    }
    // P(4) を S(5) の保護国にし、Y(同盟2) を S(5) が設立
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,5,4,'2026')")
        .execute(&state.pool).await.unwrap();
    assert_eq!(op("tok_s", AllianceAction::Create { name: "Y".into(), color_id: 5 }).await.status(), StatusCode::OK);
    let y_aid: i64 = sqlx::query_scalar("SELECT id FROM alliances WHERE name='Y'").fetch_one(&state.pool).await.unwrap();
    // X(1, 同盟1) が保護国 P(4) に宣戦 -> S(5) 自動防衛参戦、war_id 作成
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(), 1, 1, 4, "2026").await.unwrap();
    // 開戦後に N(6) が Y へ加盟し盟主就任（未交戦）
    assert_eq!(op("tok_s", AllianceAction::Invite { alliance_id: y_aid, faction_id: 6 }).await.status(), StatusCode::OK);
    let inv_n_y: i64 = sqlx::query_scalar("SELECT id FROM alliance_invites WHERE alliance_id=? AND faction_id=6")
        .bind(y_aid).fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_n", AllianceAction::Respond { invite_id: inv_n_y, accept: true }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_s", AllianceAction::Transfer { alliance_id: y_aid, faction_id: 6, expected_member_id: None, expected_target_member_id: None }).await.status(), StatusCode::OK);

    // N が Y 盟主として X(1) との T1 停戦を合意（effective_tick = 10）
    state.ip_limiter.clear();
    let mut rules = state.current_game_rules();
    rules.ceasefire_proposal_ticks = 2;
    rules.ceasefire_grace_ticks = 8;
    *state.game_rules.write() = rules;
    let run = |tok: &str, act| change_campaign(ConnectInfo(addr), State(state.clone()), auth_headers(tok), Path(war), Json(act));
    assert_eq!(run("tok_n", WarAction::Propose).await.status(), StatusCode::OK);
    let offer_t1: i64 = sqlx::query_scalar("SELECT id FROM war_offers WHERE war_id=? AND sender=6 AND recipient=1")
        .bind(war).fetch_one(&state.pool).await.unwrap();
    assert_eq!(run("tok_x", WarAction::Respond { offer_id: offer_t1, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);

    // N が Y の盟主を S(5) へ委譲し、Y から除名されて X(同盟1) へ加盟・盟主就任
    state.ip_limiter.clear();
    state.alliance_mutation_limiter.clear();
    assert_eq!(op("tok_n", AllianceAction::Transfer { alliance_id: y_aid, faction_id: 5, expected_member_id: None, expected_target_member_id: None }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_s", AllianceAction::Remove { alliance_id: y_aid, faction_id: 6, expected_member_id: None, expected_target_member_id: None }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", AllianceAction::Invite { alliance_id: 1, faction_id: 6 }).await.status(), StatusCode::OK);
    let inv_n_x: i64 = sqlx::query_scalar("SELECT id FROM alliance_invites WHERE alliance_id=1 AND faction_id=6")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_n", AllianceAction::Respond { invite_id: inv_n_x, accept: true }).await.status(), StatusCode::OK);
    assert_eq!(op("tok_x", AllianceAction::Transfer { alliance_id: 1, faction_id: 6, expected_member_id: None, expected_target_member_id: None }).await.status(), StatusCode::OK);

    // Tick を少し進め、N が X 代表として P(4) との T2 停戦を合意（T1 未到来、T2 は T1 より後）
    state.ip_limiter.clear();
    state.alliance_mutation_limiter.clear();
    sqlx::query("UPDATE membership_clock SET ticks=3").execute(&state.pool).await.unwrap();
    assert_eq!(run("tok_n", WarAction::ProposeTo { recipient: 4, terms: vec![] }).await.status(), StatusCode::OK);
    let offer_t2: i64 = sqlx::query_scalar("SELECT id FROM war_offers WHERE war_id=? AND sender=6 AND recipient=4")
        .bind(war).fetch_one(&state.pool).await.unwrap();
    assert_eq!(run("tok_p", WarAction::Respond { offer_id: offer_t2, accept: true, expected_terms_version: None }).await.status(), StatusCode::OK);

    // T1 発効: (X=1, S=5) のペアだけが終了し、(X=1, P=4) はまだ交戦中
    sqlx::query("UPDATE membership_clock SET ticks=9").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let pairs_after_t1: Vec<(i64, i64)> = sqlx::query_as("SELECT faction_a, faction_b FROM diplomacy_wars ORDER BY faction_a, faction_b")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(pairs_after_t1, vec![(1, 4)]);

    // T2 発効: (X=1, P=4) も終了
    sqlx::query("UPDATE membership_clock SET ticks=12").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let pairs_after_t2: Vec<(i64, i64)> = sqlx::query_as("SELECT faction_a, faction_b FROM diplomacy_wars ORDER BY faction_a, faction_b")
        .fetch_all(&state.pool).await.unwrap();
    assert!(pairs_after_t2.is_empty());
}

#[tokio::test]
async fn joint_schedule_honors_solo_and_alliance_seats_after_transfer() {
    for conditional in [false, true] {
    let (state, addr, generation) = alliance_fixture().await;
    insert_test_user(&state.pool, "tok_s", "tok_s").await;
    let created = create_faction(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_s"),
        Json(CreateFactionPayload { name: "宗主".into(), color_id: 4, x: Some(0), y: Some(4), expected_ap_cost: None }),
    ).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    state.game_rules.write().protectorate_rejoin_cooldown_ticks = 0;
    for sql in [
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(2,1,'防衛',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,2,3,1),(1,2,4,0)",
        "INSERT INTO protectorates(id,season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,1,4,2,'2026')",
    ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let release = change_protectorate(ConnectInfo(addr), State(state.clone()), auth_headers("tok_s"),
        Json(ProtectorateAction::Release { target_faction_id: 2, protectorate_id: 1, role: "suzerain".into() })).await;
    assert_eq!(release.status(), StatusCode::OK);
    let op = |t,a| alliance_op(&state,addr,&generation,t,a);
    let transfer = |faction_id| AllianceAction::Transfer {
        alliance_id: 2, faction_id, expected_member_id: None, expected_target_member_id: None,
    };
    for (token,action) in [
        ("tok_y",AllianceAction::Apply{alliance_id:2}),
        ("tok_z",AllianceAction::Review{request_id:1,approve:true}),
        ("tok_z",transfer(2)),
    ] { assert_eq!(op(token,action).await.status(),StatusCode::OK, "{token}"); }
    let run = |token:&str,action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers(token),Path(war),Json(action));
    assert_eq!(run("tok_x",WarAction::ProposeTo{recipient:2, terms: if conditional {
        vec![crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer { from_faction_id:1,to_faction_id:2,amount:1 }]
    } else { vec![] } }).await.status(),StatusCode::OK);
    let raw: String = sqlx::query_scalar("SELECT terms_json FROM war_offers").fetch_one(&state.pool).await.unwrap();
    let version = conditional.then(|| crate::db::ceasefire_terms::terms_version_token(&raw));
    assert_eq!(run("tok_y",WarAction::Respond{offer_id:1,accept:true, expected_terms_version: version }).await.status(),StatusCode::OK);
    assert_eq!(op("tok_y",transfer(3)).await.status(),StatusCode::OK);
    let reps: Vec<i64> = sqlx::query_scalar("SELECT rep2 FROM resolved_schedules ORDER BY rep2")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(reps, vec![2,3]);
    let list = crate::db::wars::list(&state.pool,1).await.unwrap();
    let schedules = list[0]["schedules"].as_array().unwrap();
    assert_eq!(schedules.len(),2);
    assert!(schedules.iter().all(|s| s["changed"] == i64::from(conditional)));
    if conditional {
        let r = get_joint_ceasefire(ConnectInfo(addr),State(state.clone()),auth_headers("tok_x"),Path((war,"scheduled".into(),2))).await;
        let body: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(),8192).await.unwrap()).unwrap();
        assert_eq!(body["can_accept"],false);
        assert!(body["accept_block_reasons"].to_string().contains("陣営分裂"));
    }
    sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let ended: Vec<i64> = sqlx::query_scalar("SELECT faction_b FROM diplomacy_truces WHERE faction_a=1 ORDER BY faction_b")
        .fetch_all(&state.pool).await.unwrap();
    if conditional {
        assert!(ended.is_empty());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM user_notifications WHERE user_id=1 AND title='停戦条件不成立'")
            .fetch_one(&state.pool).await.unwrap(),1);
    } else { assert_eq!(ended, vec![2,4]); }
    }
}

#[tokio::test]
async fn peaceful_exit_ignores_unrelated_campaign_and_history() {
    let (state, addr, generation) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(10,1,'X',10),(20,1,'Y',20)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("WITH RECURSIVE n(x) AS (VALUES(10) UNION ALL SELECT x+1 FROM n WHERE x<29)
        INSERT INTO alliance_members(season_id,alliance_id,faction_id)
        SELECT 1,CASE WHEN x<20 THEN 10 ELSE 20 END,x FROM n")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
        SELECT 80,faction_id,'member',id,alliance_id=10,1 FROM alliance_members WHERE alliance_id IN (10,20)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("WITH RECURSIVE n(x) AS (VALUES(10) UNION ALL SELECT x+1 FROM n WHERE x<19)
        INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,war_id,started_at)
        SELECT 1,a.x,b.x+10,80,'2026' FROM n a CROSS JOIN n b")
        .execute(&state.pool).await.unwrap();
    {
        let mut b = Board::from_terrain(1000,500,&vec![1;500000]);
        let history: std::collections::HashMap<_,_> = (0..50000).map(|i| {
            b.cells[i].faction_id = 10;
            (i, crate::board::CellEncirclement { owner_faction_id: 10, ticks: 1 })
        }).collect();
        b.cell_encirclement = history.into();
        *state.board.write() = b;
    }
    crate::board::PROGRESS_READS.with(|n| n.set(0));
    let reads = std::cell::Cell::new(0);
    crate::db::support::SUPPORT_READS.scope(reads, async {
        let _guard = state.action_mutex.lock().await;
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        // 旧経路の全戦役読取と対象を限定した処理を同じTXで比較する。
        let old = crate::db::support::load_in_tx(&mut tx, 1, &Default::default()).await.unwrap();
        assert_eq!(old.keys().filter(|k| k.1 != 0).count(), 200);
        assert!(old.contains_key(&(3, 0)));
        crate::db::support::SUPPORT_READS.with(|n| assert_eq!(n.replace(0), 1));
        let before = alliances::support_before_exit(&state, &mut tx, 1, &[3]).await.unwrap();
        // 平時補給の離脱検知のため平時キー (3, 0) は取得されるが、戦時キーは含まれない
        assert!(before.as_ref().is_some_and(|m| m.contains_key(&(3, 0)) && m.keys().all(|k| k.1 == 0)));
        crate::db::support::SUPPORT_READS.with(|n| assert_eq!(n.get(), 0));
        tx.rollback().await.unwrap();
    }).await;
    let action = AllianceAction::Leave { alliance_id: 1, expected_member_id: Some(2) };
    assert_eq!(alliance_op(&state, addr, &generation, "tok_z", action).await.status(), StatusCode::OK);
    // 平時補給の離脱判定で初回のみ所有者索引を構築しても、無関係な勢力10の履歴50,000件は保持される
    assert_eq!(state.board.read().cell_encirclement.len(), 50000);
}

#[tokio::test]
async fn alliance_individual_ceasefire_only_ends_its_pair_and_first_approval_wins() {
    for (sender, token, joint_first) in [(1_i64, "tok_x", false), (3, "tok_z", false), (3, "tok_z", true)] {
        let (state, addr, _) = alliance_fixture().await;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(), 1, 1, 2, "2026").await.unwrap();
        let run = |user: &str, action| change_campaign(
            ConnectInfo(addr), State(state.clone()), auth_headers(user), Path(war), Json(action),
        );
        assert_eq!(run("tok_z", WarAction::Join {
            expected_immediate: Some(vec![2]), expected_waiting: Some(vec![]),
        }).await.status(), StatusCode::OK);
        let started = sqlx::query_scalar("SELECT started_at FROM diplomacy_wars WHERE war_id=? AND ? IN (faction_a,faction_b)")
            .bind(war).bind(sender).fetch_one(&state.pool).await.unwrap();
        let propose = || propose_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers(token),
            Json(CeasefireProposePayload {
                expected_war: Some((Some(war), String::clone(&started))), target_faction_id: 2,
                terms: vec![], terms_display_version: None, counter_proposal_id: None,
            }));
        let accept = || respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
            Path(1), Json(CeasefireRespondPayload {
                accept: true, expected_proposal_id: None, expected_terms_version: None, terms_display_version: None,
            }));
        let joint = || run("tok_y", WarAction::Respond { offer_id: 1, accept: true, expected_terms_version: None });
        assert_eq!(propose().await.status(), StatusCode::OK);
        assert_eq!(run("tok_x", WarAction::Propose).await.status(), StatusCode::OK);
        if joint_first {
            assert_eq!(joint().await.status(), StatusCode::OK);
            assert_eq!(accept().await.status(), StatusCode::CONFLICT);
        } else {
            assert_eq!(accept().await.status(), StatusCode::OK);
            assert_eq!(joint().await.status(), StatusCode::CONFLICT);
        }
        advance_ceasefires(&state, 30).await;
        let remaining: Vec<(i64,i64)> = sqlx::query_as("SELECT faction_a,faction_b FROM war_joint WHERE war_id=?")
            .bind(war).fetch_all(&state.pool).await.unwrap();
        assert_eq!(remaining, if joint_first { vec![] } else if sender == 1 { vec![(2,3)] } else { vec![(1,2)] });
    }
}

#[tokio::test]
async fn competing_ceasefire_details_follow_signed_fronts() {
    use crate::db::ceasefire_terms::CeasefireTermInput;
    async fn body(response: Response) -> serde_json::Value {
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 8192).await.unwrap()).unwrap()
    }

    for joint_first in [false, true] {
        let (state, addr, _) = alliance_fixture().await;
        let pool = &state.pool;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *pool.acquire().await.unwrap(), 1, 1, 2, "2026").await.unwrap();
        let run = |token: &str, action| change_campaign(
            ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
        );
        assert_eq!(run("tok_x", WarAction::ProposeTo { recipient: 2, terms: vec![
            CeasefireTermInput::PointTransfer { from_faction_id: 1, to_faction_id: 2, amount: 7 },
        ] }).await.status(), StatusCode::OK);
        let propose = |token: &str, started_at| propose_ceasefire(
            ConnectInfo(addr), State(state.clone()), auth_headers(token),
            Json(CeasefireProposePayload { expected_war: Some((Some(war), started_at)), target_faction_id: 2,
                terms: vec![], terms_display_version: None, counter_proposal_id: None }),
        );
        assert_eq!(propose("tok_x", "2026".into()).await.status(), StatusCode::OK);
        let joint = || get_joint_ceasefire(ConnectInfo(addr), State(state.clone()),
            auth_headers("tok_y"), Path((war, "offer".into(), 1)));
        let single = |id| get_ceasefire_proposal(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"), Path(id));
        let offer = body(joint().await).await;
        assert_eq!(offer["can_accept"], true);
        assert_eq!(body(single(1).await).await["can_accept"], true);
        let answer_joint = |accept| run("tok_y", WarAction::Respond { offer_id: 1, accept,
            expected_terms_version: Some(offer["terms_version"].as_str().unwrap().into()) });
        let answer = |id, accept| respond_ceasefire(ConnectInfo(addr), State(state.clone()), auth_headers("tok_y"),
            Path(id), Json(CeasefireRespondPayload { accept, expected_proposal_id: None,
                expected_terms_version: None, terms_display_version: None }));
        if joint_first {
            assert_eq!(answer_joint(true).await.status(), StatusCode::OK);
            let blocked = body(single(1).await).await;
            assert_eq!(blocked["can_accept"], false);
            assert_eq!(blocked["accept_block_reasons"][0], "この戦線は一括停戦の発効待ちです");
            assert_eq!(answer(1, true).await.status(), StatusCode::CONFLICT);
            assert_eq!(answer(1, false).await.status(), StatusCode::OK);
            // 署名後の参戦は一括予約の対象外。同じ戦争でも個別に承認できる。
            assert_eq!(run("tok_z", WarAction::Join { expected_immediate: Some(vec![2]),
                expected_waiting: Some(vec![]) }).await.status(), StatusCode::OK);
            let start = sqlx::query_scalar("SELECT started_at FROM diplomacy_wars WHERE faction_a=2 AND faction_b=3")
                .fetch_one(pool).await.unwrap();
            assert_eq!(propose("tok_z", start).await.status(), StatusCode::OK);
            let id = sqlx::query_scalar("SELECT id FROM ceasefire_proposals WHERE from_faction_id=3")
                .fetch_one(pool).await.unwrap();
            assert_eq!(body(single(id).await).await["can_accept"], true);
            assert_eq!(answer(id, true).await.status(), StatusCode::OK);
        } else {
            assert_eq!(answer(1, true).await.status(), StatusCode::OK);
            let blocked = body(joint().await).await;
            assert_eq!(blocked["can_accept"], false);
            assert_eq!(blocked["accept_block_reasons"][0], "対象戦線に個別停戦の発効待ちがあります");
            assert_eq!(answer_joint(true).await.status(), StatusCode::CONFLICT);
            assert_eq!(answer_joint(false).await.status(), StatusCode::OK);
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM ceasefire_schedules").fetch_one(pool).await.unwrap();
        assert_eq!(count, if joint_first { 2 } else { 1 });
    }
}

#[tokio::test]
async fn joint_terms_apply_once_or_leave_both_fronts_at_war() {
    use crate::db::ceasefire_terms::CeasefireTermInput;
    for (amount, transfer) in [(7, false), (100_000, false), (7, true)] {
        let (state, addr, _) = alliance_fixture().await;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
        let run = |token: &str, action| change_campaign(
            ConnectInfo(addr), State(state.clone()), auth_headers(token), Path(war), Json(action),
        );
        assert_eq!(run("tok_z", WarAction::Join {
            expected_immediate: Some(vec![2]), expected_waiting: Some(vec![]),
        }).await.status(), StatusCode::OK);
        let title = crate::db::wars::campaign_title(&mut *state.pool.acquire().await.unwrap(),war).await.unwrap();
        let offer = |from| WarAction::ProposeTo { recipient: 2, terms: vec![
            CeasefireTermInput::PointTransfer { from_faction_id: from, to_faction_id: 2, amount },
        ] };
        assert_eq!(run("tok_x", offer(3)).await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(run("tok_x", offer(1)).await.status(), StatusCode::OK);
        let detail = |token: &str, kind: &str| get_joint_ceasefire(
            ConnectInfo(addr), State(state.clone()), auth_headers(token), Path((war, kind.into(), 1)),
        );
        assert_eq!(detail("tok_z","offer").await.status(), StatusCode::NOT_FOUND);
        let response = detail("tok_y","offer").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["terms"][0]["amount"], amount);
        let accept = |expected_terms_version| WarAction::Respond { offer_id: 1, accept: true, expected_terms_version };
        assert_eq!(run("tok_y", accept(None)).await.status(), StatusCode::CONFLICT);
        assert_eq!(run("tok_y", accept(Some(body["terms_version"].as_str().unwrap().into()))).await.status(), StatusCode::OK);
        assert_eq!(detail("tok_y","scheduled").await.status(), StatusCode::OK);
        if transfer {
            sqlx::query("UPDATE alliance_members SET designated=(faction_id=3) WHERE alliance_id=1")
                .execute(&state.pool).await.unwrap();
        }
        state.init_vapid_keys().await.unwrap();
        let mut push = state.take_push_receiver().unwrap();
        let mut sockets = Vec::new();
        for uid in 1..=3 {
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            state.register_ws_user_sender(uid, format!("joint-{uid}"), tx);
            sockets.push((uid,rx));
        }
        sqlx::query("UPDATE factions SET points=50").execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM diplomacy_wars WHERE war_id=?")
            .bind(war).fetch_one(&state.pool).await.unwrap();
        let balances: Vec<i64> = sqlx::query_scalar("SELECT points FROM factions ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        if amount == 100_000 {
            let mut messages = std::collections::HashMap::new();
            while let Ok(job) = push.try_recv() {
                if job.payload.title == "停戦条件不成立" {
                    for uid in job.user_ids { messages.insert(uid, job.payload.body.clone()); }
                }
            }
            for (uid, mut rx) in sockets {
                let db: String = sqlx::query_scalar("SELECT message FROM user_notifications WHERE user_id=? AND title='停戦条件不成立'")
                    .bind(uid).fetch_one(&state.pool).await.unwrap();
                let mut ws = None;
                while let Ok(frame) = rx.try_recv() {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                        if v["title"]=="停戦条件不成立" { ws = v["message"].as_str().map(String::from); }
                    }
                }
                assert_eq!(ws.as_ref(), Some(&db));
                assert_eq!(messages.get(&uid), Some(&db));
                assert!(db.starts_with(&title));
                if uid == 3 { assert_eq!(db, format!("{title}・一括停戦の条件不成立・交戦継続")); }
                else { assert!(db.contains("100000") && db.contains("残高")); }
            }
        }
        let paid = if amount == 7 && !transfer { 7 } else { 0 };
        let status = if paid == 0 { "停戦条件不成立" } else { "条件付き一括停戦発効" };
        let history: String = sqlx::query_scalar("SELECT message FROM user_notifications WHERE user_id=1 AND title=?")
            .bind(status).fetch_one(&state.pool).await.unwrap();
        assert!(history.starts_with(&title), "{history}");
        let summary: String = sqlx::query_scalar("SELECT summary FROM player_logs WHERE category='diplomacy'
            AND (summary LIKE '%停戦不成立%' OR summary LIKE '%条件付き停戦発効%') ORDER BY id DESC LIMIT 1")
            .fetch_one(&state.pool).await.unwrap();
        assert!(summary.starts_with(&title), "{summary}");
        assert_eq!(remaining, if paid == 0 { 2 } else { 0 });
        assert_eq!(balances[2] - balances[0], paid);
        assert_eq!(balances[1] - balances[2], paid);
    }
}

#[tokio::test]
async fn joint_terms_require_a_surviving_signed_front_after_tick_extinction() {
    use crate::db::ceasefire_terms::CeasefireTermInput::*;
    for survives in [false, true] {
        let (state, addr, _) = alliance_fixture().await;
        insert_test_user(&state.pool, "tok_d", "tok_d").await;
        let created = create_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_d"),
            Json(CreateFactionPayload { name: "D".into(), color_id: 4, x: Some(1), y: Some(4), expected_ap_cost: None })).await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let mut board = Board::from_terrain(250,250,&vec![1;62500]);
        for (x,y,fid) in [(1,1,1),(2,1,1),(3,1,2),(1,3,3),(1,4,4)] {
            let idx = board.idx(x,y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = fid as u8;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(x != 2);
        }
        let mut tx = state.pool.begin().await.unwrap();
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
        crate::db::persist_board_in_tx(&mut tx,1,&MapGenParams::default_with_seed(1),&board).await.unwrap();
        tx.commit().await.unwrap();
        *state.board.write() = board;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,1,4)")
            .execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,2,"2026").await.unwrap();
        let run = |token: &str, action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers(token),Path(war),Json(action));
        assert_eq!(run("tok_d",WarAction::Join { expected_immediate:Some(vec![2]), expected_waiting:Some(vec![]) }).await.status(),StatusCode::OK);
        assert_eq!(run("tok_x",WarAction::ProposeTo { recipient:2, terms:vec![
            Cession { from_faction_id:1,to_faction_id:2,spans:vec![[1,2,2]] },
            PointTransfer { from_faction_id:1,to_faction_id:2,amount:7 },
        ] }).await.status(),StatusCode::OK);
        let raw: String = sqlx::query_scalar("SELECT terms_json FROM war_offers").fetch_one(&state.pool).await.unwrap();
        assert_eq!(run("tok_y",WarAction::Respond { offer_id:1,accept:true,
            expected_terms_version:Some(crate::db::ceasefire_terms::terms_version_token(&raw)) }).await.status(),StatusCode::OK);
        sqlx::raw_sql("DELETE FROM alliance_members WHERE faction_id=4;
            UPDATE membership_clock SET ticks=29;
            UPDATE factions SET points=50, territory_count=1+(id=1), core_count=1;").execute(&state.pool).await.unwrap();
        if !survives {
            let mut board = state.board.write();
            let idx = board.idx(1,3);
            board.cells[idx].faction_id = 0;
            board.cells[idx].set_core(false);
            board.mark_index_dirty_ids(&[0]);
        }
        state.execute_hourly_tick(true).await.unwrap();
        let expected = if survives { 2 } else { 1 };
        assert_eq!(state.board.read().cells[252].faction_id,expected);
        let path = std::env::temp_dir().join(format!("joint-{}.db",rand::random::<u64>()));
        sqlx::query("VACUUM INTO ?").bind(path.to_str().unwrap()).execute(&state.pool).await.unwrap();
        let db = crate::db::init_db(&path).await.unwrap();
        let (saved,_) = crate::db::load_or_init_board(&db,1,None).await.unwrap();
        assert_eq!(saved.cells[252].faction_id,expected);
        let row: (i64,i64,i64,i64,i64) = sqlx::query_as("SELECT territory_count,points,
            (SELECT count(*) FROM timelapse_events WHERE kind='cession'),
            (SELECT count(*) FROM user_notifications WHERE title='条件付き一括停戦発効' AND user_id=1),
            (SELECT count(*) FROM diplomacy_truces WHERE faction_a=2 AND faction_b=3)
            FROM factions WHERE id=1").fetch_one(&db).await.unwrap();
        assert_eq!(row,if survives {(1,43,1,1,1)} else {(2,50,0,0,0)});
        assert_eq!(sqlx::query_as::<_,(i64,i64)>("SELECT faction_a,faction_b FROM diplomacy_wars")
            .fetch_all(&db).await.unwrap(),vec![(2,4)]);
        db.close().await;
        std::fs::remove_file(path).unwrap();
    }
}

#[tokio::test]
async fn joint_protectorate_excludes_only_signed_ally_battles() {
    for mode in ["signed", "other", "late"] {
        let (state, addr, _) = alliance_fixture().await;
        sqlx::raw_sql("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3);
            UPDATE factions SET territory_count=1,core_count=1;").execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
        let run = |token: &str, action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers(token),Path(war),Json(action));
        let join = || run("tok_z",WarAction::Join { expected_immediate:Some(vec![2]),expected_waiting:Some(vec![]) });
        if mode == "signed" { assert_eq!(join().await.status(), StatusCode::OK); }
        if mode == "other" {
            crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,3,2,"2026").await.unwrap();
        }
        let response = run("tok_x",WarAction::ProposeTo { recipient:2,terms:vec![
            crate::db::ceasefire_terms::CeasefireTermInput::Protectorate { suzerain_faction_id:1,protectorate_faction_id:2 }
        ] }).await;
        if mode == "other" { assert_eq!(response.status(),StatusCode::CONFLICT); continue; }
        assert_eq!(response.status(), StatusCode::OK);
        let response = get_joint_ceasefire(ConnectInfo(addr),State(state.clone()),auth_headers("tok_y"),Path((war,"offer".into(),1))).await;
        let body: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(),8192).await.unwrap()).unwrap();
        assert_eq!(body["can_accept"],true,"{body}");
        assert_eq!(run("tok_y",WarAction::Respond { offer_id:1,accept:true,
            expected_terms_version:Some(body["terms_version"].as_str().unwrap().into()) }).await.status(),StatusCode::OK);
        if mode == "late" { assert_eq!(join().await.status(), StatusCode::OK); }
        sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let result: (i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM protectorates),(SELECT count(*) FROM diplomacy_wars)")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(result, if mode=="signed" {(1,0)} else {(0,2)}, "{mode}");
    }
}

#[tokio::test]
async fn joint_evaluation_releases_writer_and_rechecks_offer() {
    for mutation in [
        "UPDATE war_offers SET terms_json='[]'",
        "UPDATE war_offers SET id=9",
        "UPDATE alliance_members SET designated=(faction_id=3)",
        "UPDATE war_offers SET effective_tick=90",
        "UPDATE factions SET territory_count=99 WHERE id=2",
    ] {
        let (state, addr, _) = alliance_fixture().await;
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(&state.pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
        let r = change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers("tok_x"),Path(war),
            Json(WarAction::ProposeTo { recipient:2,terms:vec![
                crate::db::ceasefire_terms::CeasefireTermInput::Protectorate { suzerain_faction_id:1,protectorate_faction_id:2 }
            ] })).await;
        assert_eq!(r.status(),StatusCode::OK);
        let raw: String = sqlx::query_scalar("SELECT terms_json FROM war_offers").fetch_one(&state.pool).await.unwrap();
        let ready = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        *state.joint_evaluation_gate.lock() = Some((ready.clone(),resume.clone()));
        let mut task = tokio::spawn(change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers("tok_y"),Path(war),
            Json(WarAction::Respond { offer_id:1,accept:true,
                expected_terms_version:Some(crate::db::ceasefire_terms::terms_version_token(&raw)) })));
        tokio::select! {
            _ = ready.notified() => {},
            result = &mut task => panic!("事前評価前に終了: {:?}",result.unwrap().status()),
        }
        // 事前評価側が接続を保持していれば、単一接続のテストDBでこの更新は進まない。
        let write = sqlx::query(mutation).execute(&state.pool).await;
        resume.notify_one();
        assert_eq!(write.unwrap().rows_affected().min(1),1);
        assert!(!task.await.unwrap().status().is_success(), "{mutation}");
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM ceasefire_schedules").fetch_one(&state.pool).await.unwrap(),0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM war_offers").fetch_one(&state.pool).await.unwrap(),1);
    }
}

#[tokio::test]
async fn alliance_join_notice_covers_invite_request_exclusions_and_unique_push_tags() {
    let (state, addr, generation) = alliance_fixture().await;
    let op = |t, a| alliance_op(&state, addr, &generation, t, a);

    // 追加勢力: M(4: 既存一般加盟), D(5: 滅亡済み加盟), O(6: 外部)
    for (tok, x, y, col) in [("tok_m", 2, 1, 4), ("tok_d", 2, 2, 5), ("tok_o", 2, 3, 6)] {
        insert_test_user(&state.pool, tok, tok).await;
        let r = create_faction(
            ConnectInfo(addr), State(state.clone()), auth_headers(tok),
            Json(CreateFactionPayload { name: tok.into(), color_id: col, x: Some(x), y: Some(y), expected_ap_cost: None }),
        ).await;
        assert_eq!(r.status(), StatusCode::CREATED);
    }
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4),(1,1,5)")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET is_extinct=1 WHERE id=5").execute(&state.pool).await.unwrap();

    // 1) 招待承諾: X(1) が Y(2) を招待 -> Y(2) が承諾
    assert_eq!(alliance_op(&state, "127.0.0.10:12345".parse().unwrap(), &generation, "tok_x",
        AllianceAction::Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
    let inv_y: i64 = sqlx::query_scalar("SELECT id FROM alliance_invites WHERE alliance_id=1 AND faction_id=2")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_y", AllianceAction::Respond { invite_id: inv_y, accept: true }).await.status(), StatusCode::OK);
    let y_seat_1: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=2")
        .fetch_one(&state.pool).await.unwrap();

    let count_join_notifs = |uid: i64| {
        let pool = state.pool.clone();
        async move {
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT id, is_read FROM user_notifications WHERE user_id=? AND kind='faction' AND title='同盟加盟' ORDER BY id")
                .bind(uid)
                .fetch_all(&pool).await.unwrap()
        }
    };
    // 既存生存加盟国 X(1), M(4) に各1件未読。新規 Y(2), 滅亡 D(5), 外部 O(6) には0件。
    let x1 = count_join_notifs(1).await;
    let m1 = count_join_notifs(4).await;
    assert_eq!(x1.len(), 1);
    assert_eq!(x1[0].1, 0);
    assert_eq!(m1.len(), 1);
    assert_eq!(m1[0].1, 0);
    assert_ne!(x1[0].0, m1[0].0);
    assert!(count_join_notifs(2).await.is_empty());
    assert!(count_join_notifs(5).await.is_empty());
    assert!(count_join_notifs(6).await.is_empty());

    // 2) 加盟申請承認: Z(3) が申請 -> X(1) が承認
    assert_eq!(op("tok_z", AllianceAction::Apply { alliance_id: 1 }).await.status(), StatusCode::OK);
    let req_z: i64 = sqlx::query_scalar("SELECT id FROM alliance_requests WHERE alliance_id=1 AND faction_id=3")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_x", AllianceAction::Review { request_id: req_z, approve: true }).await.status(), StatusCode::OK);
    let z_seat: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=3")
        .fetch_one(&state.pool).await.unwrap();

    // 操作本人 X(1) は新規分が既読(1)で1件のみ追加。M(4), Y(2) は未読(0)。Z(3), D(5), O(6) は0件。
    let x2 = count_join_notifs(1).await;
    assert_eq!(x2.len(), 2);
    assert_eq!(x2[1].1, 1);
    let m2 = count_join_notifs(4).await;
    assert_eq!(m2.len(), 2);
    assert_eq!(m2[1].1, 0);
    let y2 = count_join_notifs(2).await;
    assert_eq!(y2.len(), 1);
    assert_eq!(y2[0].1, 0);
    assert!(count_join_notifs(3).await.is_empty());
    assert!(count_join_notifs(5).await.is_empty());
    assert!(count_join_notifs(6).await.is_empty());
    // 申請者 Z(3) には従来の承認通知が1件届く。
    let z_result_cnt: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM user_notifications WHERE user_id=3 AND title='同盟加盟申請の結果'")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(z_result_cnt, 1);

    // 3) 拒否・同盟新設では「同盟加盟」通知は増えない。
    assert_eq!(op("tok_o", AllianceAction::Create { name: "新同盟".into(), color_id: 9 }).await.status(), StatusCode::OK);
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM user_notifications WHERE title='同盟加盟'")
        .fetch_one(&state.pool).await.unwrap(), 5);

    // 4) 除名→再加盟で Push タグと DB 通知 ID が別物になり、初回を既読にしても再加盟は未読のまま残る。
    assert_eq!(op("tok_x", AllianceAction::Remove {
        alliance_id: 1, faction_id: 2, expected_member_id: None, expected_target_member_id: Some(y_seat_1),
    }).await.status(), StatusCode::OK);
    assert_eq!(alliance_op(&state, "127.0.0.11:12345".parse().unwrap(), &generation, "tok_x",
        AllianceAction::Invite { alliance_id: 1, faction_id: 2 }).await.status(), StatusCode::OK);
    let inv_y2: i64 = sqlx::query_scalar("SELECT id FROM alliance_invites WHERE alliance_id=1 AND faction_id=2")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(op("tok_y", AllianceAction::Respond { invite_id: inv_y2, accept: true }).await.status(), StatusCode::OK);
    let y_seat_2: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=1 AND faction_id=2")
        .fetch_one(&state.pool).await.unwrap();

    let tag_y1 = alliances::alliance_join_push_tag(1, 1, y_seat_1);
    let tag_z = alliances::alliance_join_push_tag(1, 1, z_seat);
    let tag_y2 = alliances::alliance_join_push_tag(1, 1, y_seat_2);
    assert_eq!(tag_y1, alliances::alliance_join_push_tag(1, 1, y_seat_1));
    assert_ne!(tag_y1, tag_z);
    assert_ne!(tag_y1, tag_y2);
    assert_ne!(tag_z, tag_y2);

    // 初回通知(m2[0].0)を既読にしても、再加盟通知(m3[2].0)は別ID・未読のまま。
    sqlx::query("UPDATE user_notifications SET is_read=1 WHERE id=?")
        .bind(m2[0].0).execute(&state.pool).await.unwrap();
    let m3 = count_join_notifs(4).await;
    assert_eq!(m3.len(), 3);
    assert_eq!(m3[0], (m2[0].0, 1));
    assert_eq!(m3[2].1, 0);
    assert_ne!(m3[0].0, m3[2].0);
}

#[tokio::test]
async fn conference_requires_consent_and_applies_all_demands_together() {
    use WarAction::*;
    for (amount, leave) in [(7,false),(40,false),(7,true)] {
        let (state, addr, _) = alliance_fixture().await;
        insert_test_user(&state.pool, "tok_d", "tok_d").await;
        let created = create_faction(ConnectInfo(addr), State(state.clone()), auth_headers("tok_d"),
            Json(CreateFactionPayload { name: "D".into(), color_id: 4, x: Some(1), y: Some(4), expected_ap_cost: None })).await;
        assert_eq!(created.status(), StatusCode::CREATED);
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(2,1,'防衛',2)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,2,2),(1,2,4)",
        ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
        let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
        let run = |token: &str, action| {
            let client = match token {
                "tok_x" => "127.0.0.11:12345", "tok_y" => "127.0.0.12:12345",
                "tok_z" => "127.0.0.13:12345", _ => "127.0.0.14:12345",
            };
            change_campaign(ConnectInfo(client.parse().unwrap()),State(state.clone()),auth_headers(token),Path(war),Json(action))
        };
        assert_eq!(run("tok_z",Join { expected_immediate:Some(vec![2,4]), expected_waiting:Some(vec![]) }).await.status(),StatusCode::OK);
        let decide = |id,decision:&str| serde_json::from_value::<WarAction>(serde_json::json!({
            "action":"decide","demand_id":id,"decision":decision
        })).unwrap();
        let propose = || Convene { recipient:2, demands:vec![1,2], terms_display_version:None };
        for (id,author,token) in [(1,3,"tok_z"),(2,1,"tok_x")] {
            let demand=Demand {recipient:4, terms:vec![crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer {
                from_faction_id:4,to_faction_id:author,amount
            }]};
            assert_eq!(run(token,demand).await.status(),StatusCode::OK);
            assert_eq!(run("tok_z",decide(id,"adopt")).await.status(),StatusCode::CONFLICT);
            assert_eq!(run("tok_x",decide(id,"adopt")).await.status(),StatusCode::OK);
            assert_eq!(run("tok_y",decide(id,"agree")).await.status(),StatusCode::CONFLICT);
            assert_eq!(run("tok_x",propose()).await.status(),StatusCode::CONFLICT);
            assert_eq!(run("tok_d",decide(id,"agree")).await.status(),StatusCode::OK);
        }
        assert_eq!(run("tok_d",decide(1,"revoke")).await.status(),StatusCode::OK);
        assert_eq!(run("tok_x",propose()).await.status(),StatusCode::CONFLICT);
        assert_eq!(run("tok_d",decide(1,"agree")).await.status(),StatusCode::OK);
        assert_eq!(run("tok_x",propose()).await.status(),StatusCode::OK);
        assert_eq!(run("tok_d",decide(1,"revoke")).await.status(),StatusCode::CONFLICT);
        assert_eq!(run("tok_z",decide(1,"withdraw")).await.status(),StatusCode::CONFLICT);
        let raw:String=sqlx::query_scalar("SELECT terms_json FROM war_offers").fetch_one(&state.pool).await.unwrap();
        let version=crate::db::ceasefire_terms::terms_version_token(&raw);
        assert_eq!(run("tok_y",Respond{offer_id:1,accept:true,expected_terms_version:Some(version)}).await.status(),StatusCode::OK);
        if leave {
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=3").execute(&state.pool).await.unwrap();
        }
        sqlx::query("UPDATE factions SET points=50").execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE membership_clock SET ticks=29").execute(&state.pool).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let points:Vec<i64>=sqlx::query_scalar("SELECT points FROM factions ORDER BY id").fetch_all(&state.pool).await.unwrap();
        if amount == 40 {
            let messages: Vec<(i64,String)> = sqlx::query_as("SELECT user_id,message FROM user_notifications WHERE title='停戦条件不成立'")
                .fetch_all(&state.pool).await.unwrap();
            assert_eq!(messages.len(),4);
            for (uid, message) in messages {
                if uid <= 2 {
                    assert!(message.contains(&format!("必要: 80 / 残高: {}",points[3])), "{message}");
                } else { assert!(!message.contains("残高")); }
            }
        }
        let paid=if amount==7 && !leave {7} else {0};
        assert_eq!(points[0]-points[1],paid);
        assert_eq!(points[2]-points[1],paid);
        assert_eq!(points[1]-points[3],2*paid);
        if paid > 0 {
            sqlx::query("UPDATE factions SET name='改名後' WHERE id=3").execute(&state.pool).await.unwrap();
            let log:String=sqlx::query_scalar("SELECT summary FROM player_logs WHERE summary LIKE '停戦条件：支払%' AND target_faction_id=3")
                .fetch_one(&state.pool).await.unwrap();
            assert!(log.contains("tok_z") && log.contains("D"), "{log}");
        }
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_wars").fetch_one(&state.pool).await.unwrap(),if paid==0 {4} else {0});
    }
}

#[tokio::test]
async fn conference_transfer_back_requires_new_consent() {
    let (state, addr, generation) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let run = |token: &str, action| {
        let client = if token == "tok_x" { "127.0.0.11:12345" } else { "127.0.0.12:12345" };
        change_campaign(ConnectInfo(client.parse().unwrap()),State(state.clone()),auth_headers(token),Path(war),Json(action))
    };
    let propose = |id| WarAction::Convene {recipient:2, demands:vec![id], terms_display_version:None};
    for id in [1,2] {
        if id == 2 {
            for (token, faction_id) in [("tok_x",3),("tok_z",1)] {
                let transfer = AllianceAction::Transfer { alliance_id:1, faction_id, expected_member_id:None, expected_target_member_id:None };
                assert_eq!(alliance_op(&state,addr,&generation,token,transfer).await.status(),StatusCode::OK);
            }
            assert_eq!(run("tok_x",propose(1)).await.status(),StatusCode::CONFLICT);
        }
        let demand = WarAction::Demand {recipient:2, terms:vec![crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer {
            from_faction_id:2,to_faction_id:1,amount:7
        }]};
        assert_eq!(run("tok_x",demand).await.status(),StatusCode::OK);
        for (token, decision) in [("tok_x","adopt"),("tok_y","agree")] {
            let action=serde_json::from_value(serde_json::json!({"action":"decide","demand_id":id,"decision":decision})).unwrap();
            assert_eq!(run(token,action).await.status(),StatusCode::OK);
        }
    }
    assert_eq!(run("tok_x",propose(2)).await.status(),StatusCode::OK);
}

#[tokio::test]
async fn conference_history_distinguishes_identical_notices_after_disconnect() {
    let (state,addr,_) = alliance_fixture().await;
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&state.pool).await.unwrap();
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    let run = |action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers("tok_z"),Path(war),Json(action));
    assert_eq!(run(WarAction::Join { expected_immediate:Some(vec![2]), expected_waiting:Some(vec![]) }).await.status(),StatusCode::OK);
    let demand = || WarAction::Demand {recipient:2,terms:vec![crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer {
        from_faction_id:2,to_faction_id:3,amount:10
    }]};
    let (tx,mut rx)=tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(1,"peace-history".into(),tx);
    let (enemy,mut enemy_rx)=tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2,"peace-enemy".into(),enemy);
    assert_eq!(run(demand()).await.status(),StatusCode::OK);
    let mut history_id = None;
    let mut refreshed = false;
    while let Ok(frame)=rx.try_recv() {
        if let Ok(e)=serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
            if e["title"]=="講和会議" { history_id=e["server_id"].as_i64(); }
            if e["type"]=="conference_changed" {
                assert_eq!(e["war_id"],war);
                assert_eq!(e["user_id"],1);
                assert!(e.get("terms").is_none() && e.get("demands").is_none());
                refreshed = true;
            }
        }
    }
    assert!(refreshed);
    assert!(enemy_rx.try_recv().is_err(), "未採用の要求は相手へ通知しない");
    let first=history_id.unwrap();
    drop(rx);
    crate::db::mark_user_notifications_read(&mut *state.pool.acquire().await.unwrap(),1,1,false,&[first]).await.unwrap();
    let withdraw=serde_json::from_value(serde_json::json!({"action":"decide","decision":"withdraw","demand_id":1})).unwrap();
    assert_eq!(run(withdraw).await.status(),StatusCode::OK);
    assert_eq!(run(demand()).await.status(),StatusCode::OK);
    let history=crate::db::list_user_notifications(&state.pool,1,1,50).await.unwrap().0;
    let same:Vec<_>=history.iter().filter(|n|n.message.contains("要求が提出されました")).collect();
    assert_eq!(same.len(),2);
    assert!(same[0].id>first && !same[0].read);
    assert!(same[1].id==first && same[1].read);
}

#[tokio::test]
async fn conference_read_works_during_freeze_without_action_lock() {
    let (state,addr,_) = alliance_fixture().await;
    let war = crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
    sqlx::query(r#"INSERT INTO peace_demands(war_id,author,target,own_rep,enemy_rep,terms_json)
        VALUES(?,1,2,1,2,'[{"kind":"cession","from_faction_id":2,"to_faction_id":1,"cell_count":1,"core_count":0,"bbox":null,"spans":[[1,2,2]]}]')"#)
        .bind(war).execute(&state.pool).await.unwrap();
    *state.phase_override.write()=Some(SeasonPhase::Frozen);
    let run = |action| change_campaign(ConnectInfo(addr),State(state.clone()),auth_headers("tok_x"),Path(war),Json(action));
    let guard = state.action_mutex.lock().await;
    for (action,n) in [(WarAction::Conference,0),(WarAction::ConferenceDetail{demand_id:1},1)] {
        let response = run(action).await;
        assert_eq!(response.status(),StatusCode::OK);
        let data:serde_json::Value=serde_json::from_slice(&axum::body::to_bytes(response.into_body(),8192).await.unwrap()).unwrap();
        assert_eq!(data["demands"][0]["terms"][0]["spans"].as_array().unwrap().len(),n);
    }
    drop(guard);
    assert_eq!(run(WarAction::Propose).await.status(),StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn conference_alliance_terms_after_split_schema_migration() {
    use crate::db::ceasefire_terms::{terms_version_token, CeasefireTermInput::*};
    for (ban, peace) in [(false,false),(true,false),(false,true),(true,true)] {
        let (state,_,_) = alliance_fixture().await;
        let pool = &state.pool;
        if !ban {
            sqlx::query("ALTER TABLE alliance_cooldowns DROP COLUMN ban_ticks").execute(pool).await.unwrap();
        }
        if !peace {
            for sql in [
                "DROP TRIGGER clear_peace_campaign", "DROP TRIGGER clear_peace_front",
                "DROP TRIGGER clear_peace_offer", "DROP TRIGGER clear_peace_signatures",
                "DROP TABLE peace_demands", "DROP TABLE peace_signatures",
            ] { sqlx::query(sql).execute(pool).await.unwrap(); }
        }
        sqlx::query(if ban || peace {"PRAGMA user_version=44"} else {"PRAGMA user_version=43"})
            .execute(pool).await.unwrap();
        crate::db::migrate_test_db(pool).await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)")
            .execute(pool).await.unwrap();
        let war = crate::db::wars::declare(&mut *pool.acquire().await.unwrap(),1,1,2,"2026").await.unwrap();
        let run = |token: &str, action| {
            let addr = if token == "tok_x" { "127.0.0.11:12345" } else { "127.0.0.12:12345" };
            change_campaign(ConnectInfo(addr.parse().unwrap()),State(state.clone()),
                auth_headers(token),Path(war),Json(action))
        };
        assert_eq!(run("tok_z",WarAction::Join { expected_immediate:Some(vec![2]),expected_waiting:Some(vec![]) })
            .await.status(),StatusCode::OK);
        let title = crate::db::wars::campaign_title(&mut *pool.acquire().await.unwrap(),war).await.unwrap();
        let demand = WarAction::Demand { recipient:2, terms: vec![
            DisbandAlliance { faction_id:1, alliance_id:1 },
            AllianceBan { faction_id:2, ticks:100 },
        ] };
        assert_eq!(run("tok_x", demand).await.status(),StatusCode::OK);
        for (token,decision) in [("tok_x","adopt"),("tok_y","agree")] {
            let decide = |version| serde_json::from_value(serde_json::json!({
                "action":"decide","demand_id":1,"decision":decision,"terms_display_version":version
            })).unwrap();
            assert_eq!(run(token,decide(2)).await.status(),StatusCode::CONFLICT);
            assert_eq!(run(token,decide(3)).await.status(),StatusCode::OK);
        }
        let propose = |version| WarAction::Convene { recipient:2, demands:vec![1], terms_display_version:version };
        assert_eq!(run("tok_x",propose(None)).await.status(),StatusCode::CONFLICT);
        assert_eq!(run("tok_x",propose(Some(3))).await.status(),StatusCode::OK);
        let raw:String = sqlx::query_scalar("SELECT terms_json FROM war_offers").fetch_one(pool).await.unwrap();
        let accept = |version| WarAction::Respond { offer_id:1,accept:true,expected_terms_version:Some(version) };
        let version = terms_version_token(&raw);
        assert_eq!(run("tok_y",accept(version.clone())).await.status(),StatusCode::CONFLICT);
        assert_eq!(run("tok_y",accept(format!("v3:{version}"))).await.status(),StatusCode::OK);
        sqlx::query("UPDATE membership_clock SET ticks=(SELECT effective_tick-1 FROM ceasefire_schedules)").execute(pool).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let result:(i64,i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM alliances),
            (SELECT count(*) FROM diplomacy_wars), (SELECT ban_ticks FROM alliance_cooldowns WHERE faction_id=2)")
            .fetch_one(pool).await.unwrap();
        let history: Vec<(i64,String)> = sqlx::query_as("SELECT user_id,message FROM user_notifications
            WHERE title='条件付き一括停戦発効' ORDER BY user_id").fetch_all(pool).await.unwrap();
        assert_eq!(history.len(),3);
        for (uid, body) in history {
            assert!(body.starts_with(&title));
            if uid == 3 { assert_eq!(body,format!("{title} 一括停戦発効")); }
            else { assert!(body.contains("100"),"{body}"); }
        }
        let (log, visibility): (String,i64) = sqlx::query_as("SELECT summary,visibility FROM player_logs
            WHERE category='diplomacy' AND summary LIKE '%条件付き停戦発効%'")
            .fetch_one(pool).await.unwrap();
        assert!(log.starts_with(&title) && log.contains("100"));
        assert_eq!(visibility, LOG_VISIBILITY_DIPLOMACY_PARTIES);
        let disband: String = sqlx::query_scalar("SELECT message FROM user_notifications WHERE user_id=3 AND title='同盟解散'")
            .fetch_one(pool).await.unwrap();
        assert!(disband.starts_with(&title) && !disband.contains("100"));
        assert_eq!(result,(0,0,100));
    }
}

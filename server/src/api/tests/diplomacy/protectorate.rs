use super::*;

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

    // 初回Tick前、復旧で滅亡確定した旧宗主の行が残っていても新しい承認を妨げない。
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,is_extinct,created_at)
                 VALUES(4,1,'旧宗主',4,0,1,?)").bind(&now).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                 VALUES(1,4,2,?)").bind(&now).execute(&state.pool).await.unwrap();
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

    let relations: Vec<(i64,i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id,protectorate_faction_id FROM protectorates WHERE season_id=1",
    ).fetch_all(&state.pool).await.unwrap();
    assert_eq!(relations, vec![(1, 2)]);
    let notices: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM user_notifications WHERE title='保護国関係の成立' AND user_id=?",
    ).bind(u2).fetch_one(&state.pool).await.unwrap();
    assert_eq!(notices, 1);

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

    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated)
                 SELECT 1,alliance_id,3,0 FROM alliance_members WHERE faction_id=1")
        .execute(&state.pool).await.unwrap();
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
    let history: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT user_id,is_read FROM user_notifications WHERE title='独立戦争・開戦！' ORDER BY user_id",
    ).fetch_all(&state.pool).await.unwrap();
    assert_eq!(history, vec![(u1, false), (u2, true)]);
    let mut conn = state.pool.acquire().await.unwrap();
    let (id, body): (i64, String) = sqlx::query_as(
        "SELECT id,message FROM user_notifications WHERE user_id=? AND title='同盟国の防衛' AND NOT is_read",
    ).bind(u3).fetch_one(&mut *conn).await.unwrap();
    assert_eq!(body, "同盟国「宗主A」に対して保護国「保護B」が独立戦争を宣言しました。停戦中の相手を除き自動参戦します。");
    assert_eq!(crate::db::mark_user_notifications_read(&mut conn, 1, u3, false, &[id]).await.unwrap(), 1);
    assert!(sqlx::query_scalar::<_, bool>("SELECT is_read FROM user_notifications WHERE id=?")
        .bind(id).fetch_one(&mut *conn).await.unwrap());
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

    // 同盟名が両方なくても、防衛名簿と交戦ペアを同じ戦役として撮影する。
    for wait in [false, true] {
        let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
        sqlx::query("DELETE FROM alliance_members").execute(&mut *tx).await.unwrap();
        if wait {
            sqlx::query("INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at) VALUES(1,1,4,3,?)")
                .bind(&now).execute(&mut *tx).await.unwrap();
        }
        let war = crate::db::wars::declare_at_tick(&mut tx, 1, 4, 2, &now, 1).await.unwrap();
        let raw = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(&mut tx, 1, 1).await.unwrap();
        let snap: crate::db::timelapse_diplomacy::TimelapseDiplomacySnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(snap.campaigns.len(), 1);
        assert_eq!(snap.campaigns[0].members.len(), 3);
        assert_eq!(snap.campaigns[0].id, war);
        assert_eq!(snap.wars.len(), if wait { 1 } else { 2 });
        assert!(snap.wars.iter().all(|w| w.war_id == Some(war)));
        tx.rollback().await.unwrap();
    }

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

    let request = change_campaign(
        ConnectInfo(addr), State(state.clone()), auth_headers("tok_pd_suz"),
        Path(war_id), Json(WarAction::RequestJoin { recipient: 3 }),
    ).await;
    assert_eq!(request.status(), StatusCode::OK);
    let message: String = sqlx::query_scalar(
        "SELECT message FROM user_notifications WHERE user_id=? AND title='防衛参戦要請'",
    ).bind(u3).fetch_one(&state.pool).await.unwrap();
    // 宗主国の参戦で防衛側は複数国となるが、保護国自身には同盟名がない。
    assert!(message.contains("「宗主国」") && message.contains("「攻撃国対保護国戦争」"), "{message}");

    // 宗主同盟国(3)が任意参戦を実行 → (3, 4) で攻撃側=4 として交戦開始
    sqlx::query("UPDATE factions SET protection_remaining_ticks=4 WHERE id=3")
        .execute(&state.pool).await.unwrap();
    let mut events = state.broadcast_tx.subscribe();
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
    let frame = events.try_recv().unwrap();
    let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(event["type"], "campaign_changed");
    assert_eq!(event["protection_broken_faction_ids"], serde_json::json!([3]));
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT protection_remaining_ticks FROM factions WHERE id=3")
        .fetch_one(&state.pool).await.unwrap(), 0);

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

    // 待機も交戦も署名時点のペアだけを終了する。
    for (early, truce) in [(false, true), (true, true), (true, false), (false, false)] {
        let (state, _, war, now) = setup(false, false).await;
        let mut tx = state.pool.begin().await.unwrap();
        if truce {
            sqlx::query("INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at) VALUES(1,2,4,5,?)")
                .bind(&now).execute(&mut *tx).await.unwrap();
        }
        for before in [true, false] {
            if before == early {
                assert!(crate::db::wars::join_invited_at_tick(&mut tx, 1, war, 2, &now, 2).await.unwrap());
            }
            if before {
                sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES(1,?,1,4,1)")
                    .bind(war).execute(&mut *tx).await.unwrap();
            }
        }
        sqlx::query("UPDATE membership_clock SET ticks=2").execute(&mut *tx).await.unwrap();
        let rules = *state.game_rules.read();
        crate::db::ceasefires::advance_at_tick(&mut tx, 1, rules, 2).await.unwrap();
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=2 AND faction_b=4").execute(&mut *tx).await.unwrap();
        assert_eq!(crate::db::wars::resume_at_tick(&mut tx, 1, 2, 4, 6).await.unwrap(), truce && !early);
        let pairs: Vec<(i64,i64)> = sqlx::query_as("SELECT faction_a,faction_b FROM diplomacy_wars ORDER BY 1,2")
            .fetch_all(&mut *tx).await.unwrap();
        assert_eq!(pairs, if early { vec![(1,3),(2,3)] } else { vec![(1,3),(2,3),(2,4)] });
    }

    for (independent, enabled, solo) in [
        (false, false, false), (false, true, false),
        (true, false, false), (true, true, false), (true, false, true),
    ] {
        let (state, rel_id, _, _) = setup(false, false).await;
        state.game_rules.write().supply_cut_abandon_ticks = if enabled { 10 } else { 0 };
        state.game_rules.write().encirclement_capture_ticks = 10;
        let mut board = Board::from_terrain(100, 100, &[1; 10000]);
        for i in [0, 1, 2, 100, 101, 102, 200, 201, 202] {
            let owner = if i == 101 { 1 } else if i == 102 && !solo { 3 } else { 4 };
            board.cells[i].faction_id = owner;
            board.cells[i].layers = 1;
            board.cells[i].color_id = owner as u8;
        }
        for (i, owner) in [(4040, 1), (103, 3), (300, 4)] {
            board.cells[i].faction_id = owner;
            board.cells[i].layers = 1;
            board.cells[i].color_id = owner as u8;
            board.cells[i].set_core(true);
        }
        board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
        let mut tx = state.pool.begin().await.unwrap();
        let params = MapGenParams { width: 100, height: 100, ..MapGenParams::default_with_seed(1) };
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        sqlx::query("UPDATE factions SET territory_count=CASE id WHEN 4 THEN 8 ELSE 2 END,
                     core_count=1,ever_had_territory=1 WHERE id IN (1,3,4)")
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        board.cell_encirclement.insert(101, crate::board::CellEncirclement { owner_faction_id: 1, ticks: 9 });
        *state.board.write() = board;
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,101,1,9)")
            .execute(&state.pool).await.unwrap();
        let (token, target, role) = if independent {
            ("tok_ep_3", 4, "protectorate")
        } else {
            ("tok_ep_4", 3, "suzerain")
        };
        let release = || change_protectorate(
            ConnectInfo(addr), State(state.clone()), auth_headers(token),
            Json(ProtectorateAction::Release { target_faction_id: target, protectorate_id: rel_id, role: role.into() }),
        );
        if !enabled && !solo {
            sqlx::query("CREATE TRIGGER fail_relief BEFORE DELETE ON cell_encirclement
                         BEGIN SELECT RAISE(ABORT,'fail relief'); END")
                .execute(&state.pool).await.unwrap();
            assert!(release().await.status().is_server_error());
            assert_eq!(state.board.read().cell_encirclement[&101].ticks, 9);
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ticks FROM cell_encirclement WHERE cell_idx=101")
                .fetch_one(&state.pool).await.unwrap(), 9);
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT id FROM protectorates")
                .fetch_one(&state.pool).await.unwrap(), rel_id);
            sqlx::query("DROP TRIGGER fail_relief").execute(&state.pool).await.unwrap();
        }
        assert_eq!(release().await.status(), StatusCode::OK);
        let ticks = sqlx::query_scalar::<_, u8>("SELECT ticks FROM cell_encirclement WHERE cell_idx=101")
            .fetch_optional(&state.pool).await.unwrap();
        assert_eq!(ticks, (enabled || solo).then_some(9));
        assert_eq!(state.board.read().cell_encirclement.get(&101).map(|e| e.ticks), ticks);
        if enabled || solo { continue; }

        if independent {
            // 同Tick内に旧宗主が外周の旧保護国領を取得し、単独包囲が成立した盤面。
            {
                let mut board = state.board.write();
                board.cells[102].faction_id = 4;
                board.cells[102].color_id = 4;
                board.mark_index_dirty_ids(&[0]);
            }
            state.execute_hourly_tick(true).await.unwrap();
            assert_eq!(state.board.read().cells[101].faction_id, 1);
            assert_eq!(state.board.read().cell_encirclement[&101].ticks, 1);
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ticks FROM cell_encirclement WHERE cell_idx=101")
                .fetch_one(&state.pool).await.unwrap(), 1);
            continue;
        }

        // 次のTickより先に旧保護国の外周1マスを旧宗主へ割譲して再包囲する。
        let offer = propose_cession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ep_3"),
            Json(CessionProposePayload { target_faction_id: 4, mode: "partial".into(),
                spans: vec![[1, 2, 2]], expected_core_count: Some(0) })).await;
        let decode = |response: axum::response::Response| async move {
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        let id = decode(offer).await["id"].as_i64().unwrap();
        let detail = get_cession_proposal(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ep_4"),
            axum::extract::Path(id)).await;
        let token = decode(detail).await["confirmation_token"].as_str().unwrap().to_owned();
        let accepted = respond_cession(ConnectInfo(addr), State(state.clone()), auth_headers("tok_ep_4"),
            axum::extract::Path(id), Json(CessionRespondPayload { accept: true, expire_if_empty: false,
                confirmation_token: Some(token), accepted_debt_floor: None })).await;
        assert_eq!(decode(accepted).await["accepted"], true);
        assert_eq!(state.board.read().cells[102].faction_id, 4);
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(state.board.read().cells[101].faction_id, 1);
        assert_eq!(state.board.read().cell_encirclement[&101].ticks, 1);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ticks FROM cell_encirclement WHERE cell_idx=101")
            .fetch_one(&state.pool).await.unwrap(), 1);
    }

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
async fn defense_invite_revoked_after_protectorate_release_when_suzerain_only_waiting() {
    let setup = |suzerain_in_truce: bool| async move {
        let state = Arc::new(AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            Board::from_terrain(100, 100, &vec![1; 10000]),
            MapGenParams::default_with_seed(1),
            1,
        ));
        *state.phase_override.write() = Some(SeasonPhase::Active);
        let now = crate::db::now_rfc3339();
        for fid in 1..=4i64 {
            let uid = insert_test_user(&state.pool, &format!("di_{fid}"), &format!("tok_di_{fid}")).await;
            let name = format!("勢力{fid}");
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                 VALUES (?, 1, ?, ?, ?, ?)",
            )
            .bind(fid)
            .bind(&name)
            .bind(fid)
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
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at)
                 VALUES (?, ?, 0, ?)",
            )
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        // S(4) と C(3) は同盟、P(2) は S(4) の保護国。A(1) が P(2) へ宣戦。
        sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '宗主同盟', 1)")
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO alliance_members (alliance_id, season_id, faction_id, designated) VALUES (10, 1, 4, 1), (10, 1, 3, 0)")
            .execute(&state.pool)
            .await
            .unwrap();
        let rel_id: i64 = sqlx::query_scalar(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 4, 2, ?) RETURNING id",
        )
        .bind(&now)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        if suzerain_in_truce {
            sqlx::query(
                "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
                 VALUES (1, 1, 4, 5, ?)",
            )
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        let mut conn = state.pool.acquire().await.unwrap();
        let war_id = crate::db::wars::declare_at_tick(&mut conn, 1, 1, 2, &now, 1)
            .await
            .unwrap();
        drop(conn);
        (state, rel_id, war_id, now)
    };

    let addr: SocketAddr = "127.0.0.1:4209".parse().unwrap();

    // ケース1: S が不可侵で待機のみ → 平和解除で C(3) の防衛招待は失効し、再締結(別ID)でも復活しない
    {
        let (state, rel_id, war_id, now) = setup(true).await;
        let mut conn = state.pool.acquire().await.unwrap();
        assert!(crate::db::wars::has_invitation(&mut *conn, 1, 3, Some(war_id), None)
            .await
            .unwrap());
        let (imm_before, _) = crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 3)
            .await
            .unwrap();
        assert_eq!(imm_before, vec![1]);
        drop(conn);

        // 自動防衛用 protectorate_id は NULL のまま defense_* に元関係IDと宗主国が入る
        let (prot_id, def_pr_id, def_suz_fid): (Option<i64>, Option<i64>, Option<i64>) = sqlx::query_as(
            "SELECT protectorate_id, defense_protectorate_id, defense_suzerain_fid
             FROM war_members WHERE war_id=? AND fid=3",
        )
        .bind(war_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(prot_id, None);
        assert_eq!(def_pr_id, Some(rel_id));
        assert_eq!(def_suz_fid, Some(4));

        assert_eq!(
            change_protectorate(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_di_4"),
                Json(ProtectorateAction::Release {
                    target_faction_id: 2,
                    protectorate_id: rel_id,
                    role: "suzerain".into(),
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );

        let mut conn = state.pool.acquire().await.unwrap();
        assert!(!crate::db::wars::has_invitation(&mut *conn, 1, 3, Some(war_id), None)
            .await
            .unwrap());
        let (imm_after, wait_after) =
            crate::db::wars::preview_join_opponents(&mut conn, 1, war_id, 3)
                .await
                .unwrap();
        assert!(imm_after.is_empty());
        assert!(wait_after.is_empty());
        assert!(!crate::db::wars::join_invited_at_tick(&mut conn, 1, war_id, 3, &now, 2)
            .await
            .unwrap());
        drop(conn);

        let campaigns = crate::db::wars::list(&state.pool, 1).await.unwrap();
        let c_member = campaigns
            .iter()
            .find(|c| c["id"].as_i64() == Some(war_id))
            .unwrap()["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"].as_i64() == Some(3))
            .unwrap();
        assert_eq!(c_member["defense_invite_active"].as_i64(), Some(0));

        // 別IDで再締結しても旧資格は復活しない
        sqlx::query(
            "INSERT INTO protectorates (id, season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (?, 1, 4, 2, ?)",
        )
        .bind(rel_id + 100)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        let mut conn = state.pool.acquire().await.unwrap();
        assert!(!crate::db::wars::has_invitation(&mut *conn, 1, 3, Some(war_id), None)
            .await
            .unwrap());
    }

    // 対照: S が既に実交戦に入っていた場合は解除後も C(3) の招待は有効
    {
        let (state, rel_id, war_id, _now) = setup(false).await;
        assert_eq!(
            change_protectorate(
                ConnectInfo(addr),
                State(state.clone()),
                auth_headers("tok_di_4"),
                Json(ProtectorateAction::Release {
                    target_faction_id: 2,
                    protectorate_id: rel_id,
                    role: "suzerain".into(),
                }),
            )
            .await
            .status(),
            StatusCode::OK
        );
        let mut conn = state.pool.acquire().await.unwrap();
        assert!(crate::db::wars::has_invitation(&mut *conn, 1, 3, Some(war_id), None)
            .await
            .unwrap());
    }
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
            expected_war: Some((None, "2026".into())),
            target_faction_id: 2,
            terms: vec![CeasefireTermInput::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            }],
            terms_display_version: None, counter_proposal_id: None,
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

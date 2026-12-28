use super::*;

#[tokio::test]
async fn private_failed_terms_are_not_returned_by_public_logs() {
    use axum::extract::{ConnectInfo, State, Query};
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};
    let state = std::sync::Arc::new(setup_conditional_ceasefire_state().await);
    state.game_rules.write().point_settlement_interval_ticks = 20;
    sqlx::query("DELETE FROM protectorates").execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET points=100").execute(&state.pool).await.unwrap();
    let terms = vec![
        CeasefireTerm::Protectorate { suzerain_faction_id: 1, protectorate_faction_id: 2 },
        CeasefireTerm::PointTransfer { from_faction_id: 2, to_faction_id: 1, amount: 500 },
    ];
    sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json) VALUES(1,0,1,2,1,?)")
        .bind(serialize_terms(&terms).unwrap()).execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let result: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM diplomacy_wars),(SELECT COUNT(*) FROM protectorates),
                (SELECT COUNT(*) FROM factions WHERE id IN (1,2) AND points=100)",
    ).fetch_one(&state.pool).await.unwrap();
    assert_eq!(result, (1, 0, 2));
    let addr = "127.0.0.1:4234".parse().unwrap();
    for uid in 0..=3 {
        let mut headers = axum::http::HeaderMap::new();
        if uid != 0 {
            let token = format!("test_log_{uid}");
            sqlx::query("INSERT INTO sessions(token,user_id,created_at,expires_at_unix) VALUES(?,?,?,unixepoch()+3600)")
                .bind(crate::auth::hash_session_token(&token)).bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
            headers.insert("x-logout-id", crate::api::logout_id(&token).parse().unwrap());
            headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        let response = if uid == 0 || uid == 3 {
            crate::api::get_player_logs(ConnectInfo(addr), State(state.clone()), headers,
                Query(serde_json::from_str("{}").unwrap())).await
        } else {
            crate::api::list_notifications(ConnectInfo(addr), State(state.clone()), headers,
                Query(crate::api::ListNotificationsQuery { limit: None })).await
        };
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        if uid == 0 || uid == 3 {
            let row = json["logs"].as_array().unwrap().iter()
                .find(|v| v["summary"].as_str().unwrap().contains("停戦不成立")).unwrap();
            assert_eq!(row["summary"], "「A」↔「B」停戦不成立・交戦継続");
        } else {
            let msg = json["items"].as_array().unwrap().iter()
                .find(|v| v["title"] == "停戦条件不成立").unwrap()["message"].as_str().unwrap();
            assert!(msg.contains("必要: 500") && msg.contains("残高: 100"), "{msg}");
        }
    }
}

#[tokio::test]
async fn conditional_ceasefire_executes_territory_swap_and_protectorate_terms_atomically() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    // 解除対象のオンライン・オフライン各1名と無関係な利用者。
    sqlx::query("INSERT INTO users(id, username, password_hash, ap, faction_id, created_at)
        VALUES(4,'offline','h',100,3,'2026'),(5,'other','h',100,5,'2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
        VALUES(5,1,'other',5,5,'2026')").execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(3,4,'2026'),(5,5,'2026')")
        .execute(&state.pool).await.unwrap();
    let (sender, mut rx) = tokio::sync::mpsc::channel(64);
    state.register_ws_user_sender(3, "release".into(), sender);
    state.init_vapid_keys().await.unwrap();
    let mut pushes = state.take_push_receiver().unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT user_id,message FROM user_notifications
        WHERE title='保護国関係の解除' OR (kind='ceasefire' AND user_id>=3) ORDER BY user_id")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [3, 4]);
    assert!(rows.iter().all(|r| r.1.contains("保護解除") && !r.1.contains("割譲")));
    let mut delivered = 0;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let e: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if e["title"] == "保護国関係の解除" {
                assert_eq!(e["message"], rows[0].1);
                delivered += 1;
            }
        }
    }
    assert_eq!(delivered, 1);
    let mut pushed = Vec::new();
    while let Ok(job) = pushes.try_recv() {
        if job.payload.title == "保護国関係の解除" { pushed.extend(job.user_ids); }
    }
    pushed.sort_unstable();
    assert_eq!(pushed, [3, 4]);

    // 戦争終了・不可侵期間開始
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 0);
    let truces: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truces, 1);

    // 盤面セル交換・色更新・塗り記録クリア・非中核維持
    {
        let board = state.board.read();
        let i8 = board.idx(8, 5);
        let i9 = board.idx(9, 5);
        assert_eq!(board.cells[i8].faction_id, 2);
        assert_eq!(board.cells[i8].color_id, 2);
        assert_eq!(board.cells[i8].layers, 2);
        assert!(!board.cells[i8].is_core());
        assert_eq!(board.cell_painters[i8], 0);
        assert_eq!(board.cells[i9].faction_id, 1);
        assert_eq!(board.cells[i9].color_id, 1);
        assert_eq!(board.cells[i9].layers, 2);
        assert!(!board.cells[i9].is_core());
        assert_eq!(board.cell_painters[i9], 0);
    }

    // 保護国関係: (2, 3) 解除・(1, 2) 成立
    let prots: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1 ORDER BY suzerain_faction_id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(prots, vec![(1, 2)]);

    // タイムラプスイベント・通知タイトル検証
    let notif_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = 1 AND user_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        notif_titles.iter().any(|t| t == "条件付き停戦発効"),
        "expected 条件付き停戦発効, got {notif_titles:?}"
    );
    let ev_kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM timelapse_events WHERE season_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(ev_kinds.contains(&"war_ended".to_string()));
    assert!(ev_kinds.contains(&"cession".to_string()));
    assert!(ev_kinds.contains(&"protectorate_ended".to_string()));
    assert!(ev_kinds.contains(&"protectorate_formed".to_string()));
}

#[tokio::test]
async fn conditional_ceasefire_rolls_back_all_when_condition_becomes_unfulfillable() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
        CeasefireTerm::Protectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    // 猶予期間中に B(2) が同盟へ加盟したため保護国化が不成立になる
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, 1, 'Ally', 9)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id) VALUES (1, 1, 2)")
        .execute(&state.pool)
        .await
        .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_notifications WHERE title='保護国関係の解除'")
        .fetch_one(&state.pool).await.unwrap(), 0);
    // 交戦継続・不可侵なし・割譲と保護国解除も一切適用されない
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 1);
    let truces: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(truces, 0);
    let prots: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(prots, vec![(2, 3)]);
    assert_eq!(state.board.read().cells[state.board.read().idx(9, 5)].faction_id, 2);
    let notif_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = 1 AND user_id = 1",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(
        notif_titles.iter().any(|t| t == "停戦条件不成立"),
        "expected 停戦条件不成立, got {notif_titles:?}"
    );
}

#[tokio::test]
async fn conditional_ceasefire_handles_partial_loss_and_already_fulfilled_noop() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    // ケース1: 対象2マスのうち1マスが第三者に奪われても残存1マスが有効なら割譲して成立
    let state = setup_conditional_ceasefire_state().await;
    {
        let mut board = state.board.write();
        let i10 = board.idx(10, 5);
        board.cells[i10].faction_id = 3;
        board.cells[i10].color_id = 3;
        let cid = (5 / crate::board::CHUNK_SIZE) * board.chunks_x + (10 / crate::board::CHUNK_SIZE);
        board.mark_index_dirty_ids(&[cid]);
    }
    let terms = vec![CeasefireTerm::Cession {
        from_faction_id: 2,
        to_faction_id: 1,
        spans: vec![[5, 9, 10]],
        cell_count: 2,
        core_count: 0,
        bbox: Some([9, 5, 10, 5]),
    }];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap(),
        0
    );
    {
        let board = state.board.read();
        assert_eq!(board.cells[board.idx(9, 5)].faction_id, 1);
        assert_eq!(board.cells[board.idx(10, 5)].faction_id, 3);
    }

    // ケース2: 対象割譲が既に受取側所有＋保護国解除対象が既に解除済みなら no-op で成立
    let state2 = setup_conditional_ceasefire_state().await;
    {
        let mut board = state2.board.write();
        let i9 = board.idx(9, 5);
        board.cells[i9].faction_id = 1;
        board.cells[i9].color_id = 1;
        let cid = (5 / crate::board::CHUNK_SIZE) * board.chunks_x + (9 / crate::board::CHUNK_SIZE);
        board.mark_index_dirty_ids(&[cid]);
    }
    sqlx::query("DELETE FROM protectorates WHERE season_id = 1")
        .execute(&state2.pool)
        .await
        .unwrap();
    let noop_terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 2,
            to_faction_id: 1,
            spans: vec![[5, 9, 9]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([9, 5, 9, 5]),
        },
        CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 2,
            protectorate_faction_id: 3,
            protectorate_name: Some("D".into()),
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&noop_terms).unwrap())
    .execute(&state2.pool)
    .await
    .unwrap();
    state2.execute_hourly_tick(true).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM user_notifications WHERE title='保護国関係の解除'")
        .fetch_one(&state2.pool).await.unwrap(), 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state2.pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn same_tick_conditional_ceasefires_match_regardless_of_insert_order() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    async fn run_case(insert_protectorate_first: bool) -> (Vec<(i64, i64)>, Vec<(i64, i64)>, Vec<String>, Vec<String>) {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        for (x, y, fid, color, painter) in [
            (5, 5, 1u16, 1u8, 1u32), // C(1): B(2) の現宗主国
            (10, 5, 2, 2, 2),        // B(2): 保護国
            (11, 5, 3, 3, 3),        // A(3): B(2) を新たに保護国化したい（Bより上位にするため2マス・Bと隣接）
            (12, 5, 3, 3, 3),
            (20, 5, 4, 4, 4),        // D(4): A(3) の交戦相手
        ] {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = color;
            board.cells[idx].layers = 2;
            board.cells[idx].set_core(true);
            board.cell_painters[idx] = painter;
        }
        let state = AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            board,
            MapGenParams::default_with_seed(1),
            1,
        );
        *state.phase_override.write() = Some(SeasonPhase::Active);
        for (id, name, color) in [(1i64, "C", 1i64), (2, "B", 2), (3, "A", 3), (4, "D", 4)] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (?, ?, 'h', 100, ?, '2026')",
            )
            .bind(id)
            .bind(format!("u{id}"))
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
            .bind(color)
            .bind(id)
            .bind(if id == 3 { 2i64 } else { 1i64 })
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
        sqlx::query(
            "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at)
             VALUES (1, 1, 2, '2026'), (1, 3, 4, '2026')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 1, 2, '2026')",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let release_terms = serialize_terms(&[CeasefireTerm::ReleaseProtectorate {
            suzerain_faction_id: 1,
            protectorate_faction_id: 2,
            protectorate_name: Some("B".into()),
        }])
        .unwrap();
        let form_terms = serialize_terms(&[CeasefireTerm::Protectorate {
            suzerain_faction_id: 3,
            protectorate_faction_id: 2,
        }])
        .unwrap();

        let inserts = if insert_protectorate_first {
            [(3i64, 4i64, form_terms), (1i64, 2i64, release_terms)]
        } else {
            [(1i64, 2i64, release_terms), (3i64, 4i64, form_terms)]
        };
        for (sender, recipient, json) in inserts {
            sqlx::query(
                "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
                 VALUES (1, 0, ?, ?, 1, ?)",
            )
            .bind(sender)
            .bind(recipient)
            .bind(json)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        state.execute_hourly_tick(true).await.unwrap();

        let wars: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = 1 ORDER BY faction_a, faction_b",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let prots: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = 1 ORDER BY suzerain_faction_id, protectorate_faction_id",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let logs: Vec<String> = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE season_id = 1 ORDER BY id",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        let notifs: Vec<String> = sqlx::query_scalar(
            "SELECT title || ':' || message FROM user_notifications WHERE season_id = 1 ORDER BY user_id, title, message",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        (wars, prots, logs, notifs)
    }

    let r1 = run_case(false).await;
    let r2 = run_case(true).await;

    assert_eq!(r1.0, Vec::<(i64, i64)>::new(), "両戦争とも発効すること");
    assert_eq!(r1.1, vec![(3, 2)], "C→B解放後にA→B保護国化が成立すること");
    assert_eq!(r1, r2, "保存順にかかわらず戦争・保護関係・ログ・通知が一致すること");
}

#[tokio::test]
async fn conditional_ceasefire_revalidates_protectorate_connectivity_after_cessions() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm, PROTECTORATE_CONNECTIVITY_ERR};

    // helper: A(1) の本土(2,2)/(3,2)/(4,2) と B(2) の本土(35,35) を離して配置する。
    // keep_second_contact が true なら A(1) の第2飛び地(35,36) を残す。
    // drop_before_tick が true なら発効前に唯一の飛び地(34,35) を消去する。
    async fn run_case(
        keep_second_contact: bool,
        drop_before_tick: bool,
    ) -> (bool, bool, i64, i64, u16, bool, bool) {
        let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
        let mut set_cell = |x: usize, y: usize, fid: u16, color: u8, is_core: bool| {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = color;
            board.cells[idx].layers = 2;
            board.cells[idx].set_core(is_core);
            board.cell_painters[idx] = u32::from(fid);
        };
        // A(1) 本土（中核3マス）
        set_cell(2, 2, 1, 1, true);
        set_cell(3, 2, 1, 1, true);
        set_cell(4, 2, 1, 1, true);
        // A(1) の飛び地（B の中核 (35,35) に隣接する唯一の接点）
        if !drop_before_tick {
            set_cell(34, 35, 1, 1, false);
        }
        // 対照ケース用: A(1) の第2の接点
        if keep_second_contact {
            set_cell(35, 36, 1, 1, false);
        }
        // B(2) 本土（中核1マス）
        set_cell(35, 35, 2, 2, true);
        // 既存保護国関係の確認用: 離れた C(3) -> D(4)
        set_cell(45, 5, 3, 3, true);
        set_cell(46, 5, 3, 3, true);
        set_cell(5, 45, 4, 4, true);

        let state = AppState::new(
            test_config(),
            init_memory_db().await.unwrap(),
            board,
            MapGenParams::default_with_seed(1),
            1,
        );
        *state.phase_override.write() = Some(SeasonPhase::Active);
        for (id, name, color, terr, core, pts) in [
            (1i64, "A", 1i64, 4i64, 3i64, 100i64),
            (2, "B", 2, 1, 1, 50),
            (3, "C", 3, 2, 1, 100),
            (4, "D", 4, 1, 1, 50),
        ] {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (?, ?, 'h', 100, ?, '2026')",
            )
            .bind(id)
            .bind(format!("u{id}"))
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, is_extinct, ever_had_territory, created_at)
                 VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, '2026')",
            )
            .bind(id)
            .bind(name)
            .bind(color)
            .bind(id)
            .bind(terr)
            .bind(core)
            .bind(pts)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')",
            )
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
        // 既存の保護国関係 (C -> D): 地理的に離れていても解除されないことを確認
        sqlx::query("INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at) VALUES (1, 3, 4, '2026')")
            .execute(&state.pool)
            .await
            .unwrap();

        let terms = serialize_terms(&[
            CeasefireTerm::Cession {
                from_faction_id: 1,
                to_faction_id: 2,
                spans: vec![[35, 34, 34]],
                cell_count: 1,
                core_count: 0,
                bbox: Some([34, 35, 34, 35]),
            },
            CeasefireTerm::PointTransfer {
                from_faction_id: 2,
                to_faction_id: 1,
                amount: 10,
            },
            CeasefireTerm::Protectorate {
                suzerain_faction_id: 1,
                protectorate_faction_id: 2,
            },
        ])
        .unwrap();
        sqlx::query(
            "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
             VALUES (1, 0, 1, 2, 1, ?)",
        )
        .bind(terms)
        .execute(&state.pool)
        .await
        .unwrap();

        state.execute_hourly_tick(true).await.unwrap();

        let war_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let ab_prot: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=1 AND suzerain_faction_id=1 AND protectorate_faction_id=2)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let cd_prot: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=1 AND suzerain_faction_id=3 AND protectorate_faction_id=4)",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE season_id=1 AND id=1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE season_id=1 AND id=2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let enclave_owner = {
            let b = state.board.read();
            b.cells[b.idx(34, 35)].faction_id
        };
        let fail_logged: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM user_notifications WHERE season_id=1 AND message LIKE ?)",
        )
        .bind(format!("%{PROTECTORATE_CONNECTIVITY_ERR}%"))
        .fetch_one(&state.pool)
        .await
        .unwrap();
        (war_exists, ab_prot, a_pts, b_pts, enclave_owner, cd_prot, fail_logged)
    }

    // 1. 唯一の接点を割譲して切断 → すべて未適用・戦争継続・既存C->Dは維持
    let (war, ab, a_pts, b_pts, owner, cd, fail_log) = run_case(false, false).await;
    assert!(war, "唯一の接点を譲って切断する複合停戦は不成立で戦争継続");
    assert!(!ab, "保護国化されないこと");
    assert_eq!(owner, 1, "割譲も適用されないこと");
    assert!(b_pts >= 50 && a_pts < 110 + 30, "ポイント移譲も適用されないこと (a={a_pts}, b={b_pts})");
    assert!(cd, "既存の保護国関係は切断だけで解除されないこと");
    assert!(fail_log, "不成立理由に地理条件エラーが記録されること");

    // 2. 対照: 第2接点が残る → 割譲・保護国化・停戦がすべて成立
    let (war2, ab2, _a2, _b2, owner2, cd2, _fl2) = run_case(true, false).await;
    assert!(!war2, "接点が残る複合停戦は成立して戦争終了");
    assert!(ab2, "保護国化が成立すること");
    assert_eq!(owner2, 2, "割譲が適用されること");
    assert!(cd2, "既存の保護国関係が維持されること");

    // 3. 承認後に接点を失ったケース → 発効時に不成立・既存C->Dは維持
    let (war3, ab3, _a3, _b3, _owner3, cd3, _fl3) = run_case(false, true).await;
    assert!(war3, "承認後に接点を失った場合は不成立で戦争継続");
    assert!(!ab3, "保護国化されないこと");
    assert!(cd3, "既存の保護国関係が維持されること");
}

#[tokio::test]
async fn conditional_ceasefire_point_transfer_uses_post_income_and_pre_cession_income() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    state.game_rules.write().point_settlement_interval_ticks = 1;
    // A(1): 中核1(dev=1) + 占領地3 => 純利益 10 - 3 = 7。開始残高 7 + 7 = 14 >= 14 で成立。
    // B(2): 純利益 7 + 保護国D(3)純利益10の50%(=5) = 12。移譲後 (0, 12 + 14) = (0, 26)。
    sqlx::query("UPDATE factions SET points = 7 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 2,
            amount: 14,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 0);
    let a_pts: i64 =
        sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let b_pts: i64 =
        sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!((a_pts, b_pts), (0, 26));
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 2);
}

#[tokio::test]
async fn conditional_ceasefire_point_transfer_fails_when_insufficient_even_after_income() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};

    let state = setup_conditional_ceasefire_state().await;
    state.game_rules.write().point_settlement_interval_ticks = 1;
    // A(1): 開始残高 6 + 今 Tick 純利益 7 = 13 < 14 のため停戦不成立・戦争継続
    sqlx::query("UPDATE factions SET points = 6 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    let terms = vec![
        CeasefireTerm::Cession {
            from_faction_id: 1,
            to_faction_id: 2,
            spans: vec![[5, 8, 8]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([8, 5, 8, 5]),
        },
        CeasefireTerm::PointTransfer {
            from_faction_id: 1,
            to_faction_id: 2,
            amount: 14,
        },
    ];
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, ?)",
    )
    .bind(serialize_terms(&terms).unwrap())
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let summary: String = sqlx::query_scalar("SELECT summary FROM player_logs WHERE summary LIKE '%停戦不成立%'")
        .fetch_one(&state.pool).await.unwrap();
    assert!(summary.ends_with("」停戦不成立・交戦継続"));
    assert!(!summary.contains("14") && !summary.contains("13"));
    let message: String = sqlx::query_scalar("SELECT message FROM user_notifications WHERE title='停戦条件不成立'")
        .fetch_one(&state.pool).await.unwrap();
    assert!(message.contains("14") && message.contains("13"), "{message}");
    assert_eq!(wars, 1, "残高不足の賠償条件では戦争が継続するべき");
    let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(a_pts, 13);
    assert_eq!(b_pts, 12);
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 1);
}

#[tokio::test]
async fn unknown_or_corrupt_ceasefire_terms_do_not_execute_unconditional_or_partial() {
    // 1) 未知タグ混在（割譲 + 未知タグ）は不成立となり、戦争継続・割譲未適用・ポイント移譲なし
    let state = setup_conditional_ceasefire_state().await;
    sqlx::query("UPDATE factions SET points = 20 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE factions SET points = 5 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '[{\"kind\":\"cession\",\"from_faction_id\":1,\"to_faction_id\":2,\"spans\":[[5,8,8]],\"cell_count\":1,\"core_count\":0,\"bbox\":[8,5,8,5]},{\"kind\":\"future_reparation\",\"amount\":10}]')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();
    let wars: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(wars, 1, "未知タグ混在の停戦は無条件成立や一部適用をせず戦争を継続するべき");
    assert_eq!(state.board.read().cells[5 * 50 + 8].faction_id, 1);
    let a_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let b_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!((a_pts, b_pts), (20, 5));

    // 2) 壊れた非空 JSON も無条件停戦にせず戦争を継続する
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '{broken')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let wars_after_corrupt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(wars_after_corrupt, 1);

    // 3) 明示的な "[]"（正式な無条件停戦）は従来どおり成立する
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '[]')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let wars_after_uncond: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(wars_after_uncond, 0);
}

#[tokio::test]
async fn conditional_cession_rechecks_third_party_encirclement_at_commit() {
    use crate::api;
    use axum::{
        extract::{ConnectInfo, Path, State},
        Json,
    };
    async fn ok(response: axum::response::Response) -> serde_json::Value {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert!(
            status.is_success(),
            "{status} {}",
            String::from_utf8_lossy(&body)
        );
        serde_json::from_slice(&body).unwrap()
    }
    for (cut, mode) in [(0, 0), (20, 0), (0, 1), (20, 1), (0, 2)] {
        let treaty_cession = mode == 0;
        let receiver = if treaty_cession { 1 } else { 3 };
        let state = std::sync::Arc::new(setup_conditional_ceasefire_state().await);
        state.game_rules.write().supply_cut_abandon_ticks = cut;
        state.game_rules.write().encirclement_capture_ticks = 10;
        sqlx::query("DELETE FROM protectorates")
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,2,3,'2026')")
            .execute(&state.pool).await.unwrap();
        if !treaty_cession {
            sqlx::query("DELETE FROM diplomacy_wars WHERE faction_a=1")
                .execute(&state.pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at) VALUES(1,1,3,'2026')").execute(&state.pool).await.unwrap();
            sqlx::query("UPDATE factions SET points=100")
                .execute(&state.pool)
                .await
                .unwrap();
        }
        let i = {
            let mut b = state.board.write();
            let i = b.idx(10, 7);
            let contact = b.idx(10, 5);
            b.cells[contact].faction_id = 1;
            b.cells[contact].color_id = 1;
            b.cells[contact].set_core(true);
            for y in 6..=8 {
                for x in 9..=11 {
                    let idx = b.idx(x, y);
                    let fid = if idx == i { 3 } else { 2 };
                    if !treaty_cession && idx != i && idx != i - 50 {
                        b.cells[idx] = Default::default();
                        b.cells[idx].terrain = 0;
                        continue;
                    }
                    b.cells[idx].faction_id = fid;
                    b.cells[idx].color_id = fid as u8;
                    b.cells[idx].layers = 1;
                }
            }
            if !treaty_cession {
                let other = b.idx(30, 30);
                for y in 29..=31 {
                    for x in 29..=31 {
                        let idx = b.idx(x, y);
                        let owner = if idx == other { 3 } else { 1 };
                        b.cells[idx].faction_id = owner;
                        b.cells[idx].color_id = owner as u8;
                        b.cells[idx].layers = 1;
                    }
                }
                b.cell_encirclement.insert(
                    other,
                    crate::board::CellEncirclement {
                        owner_faction_id: 3,
                        ticks: 4,
                    },
                );
            }
            b.clear_terrain_topology();
            b.cell_encirclement.insert(
                i,
                crate::board::CellEncirclement {
                    owner_faction_id: 3,
                    ticks: 8,
                },
            );
            i
        };
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,?,3,8)")
            .bind(i as i64).execute(&state.pool).await.unwrap();
        let addr = "127.0.0.1:12563".parse().unwrap();
        for (uid, token) in [(1, "cession_a"), (2, "cession_b"), (3, "cession_c")] {
            sqlx::query("INSERT INTO sessions(token,user_id,expires_at_unix,created_at) VALUES(?,?,unixepoch()+3600,?)")
                .bind(crate::auth::hash_session_token(token)).bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
        }
        let headers = |uid: i64| {
            let token = if uid == 1 {
                "cession_a"
            } else if uid == 2 {
                "cession_b"
            } else {
                "cession_c"
            };
            let mut h = axum::http::HeaderMap::new();
            h.insert("authorization", format!("Bearer {token}").parse().unwrap());
            h.insert("x-expected-user-id", uid.to_string().parse().unwrap());
            h.insert("x-expected-faction-id", uid.to_string().parse().unwrap());
            h.insert(
                "x-logout-id",
                crate::auth::hash_session_token(&format!("logout:{token}"))
                    .parse()
                    .unwrap(),
            );
            h
        };
        state.game_rules.write().ceasefire_proposal_ticks = 1;
        state.game_rules.write().ceasefire_grace_ticks = 0;
        let proposal = ok(api::propose_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            headers(2),
            Json(api::CeasefireProposePayload {
                expected_war: Some((None, "2026".into())),
                target_faction_id: receiver,
                terms_display_version: None, counter_proposal_id: None,
                terms: if mode == 1 {
                    vec![]
                } else if mode == 2 {
                    vec![
                        crate::db::ceasefire_terms::CeasefireTermInput::PointTransfer {
                            from_faction_id: 2,
                            to_faction_id: 3,
                            amount: 1,
                        },
                    ]
                } else {
                    vec![crate::db::ceasefire_terms::CeasefireTermInput::Cession {
                        from_faction_id: 2,
                        to_faction_id: 1,
                        spans: vec![[6, 10, 10]],
                    }]
                },
            }),
        )
        .await)
        .await;
        let id = proposal["id"].as_i64().unwrap();
        let detail = ok(api::get_ceasefire_proposal(
            ConnectInfo(addr),
            State(state.clone()),
            headers(receiver),
            Path(id),
        )
        .await)
        .await;
        assert_eq!(detail["can_accept"], true, "{detail}");
        ok(api::respond_ceasefire(
            ConnectInfo(addr),
            State(state.clone()),
            headers(receiver),
            Path(id),
            Json(api::CeasefireRespondPayload {
                accept: true,
                expected_proposal_id: Some(id),
                expected_terms_version: detail["terms_version"].as_str().map(str::to_owned),
                terms_display_version: Some(2),
            }),
        )
        .await)
        .await;
        if mode == 1 && cut == 0 {
            // 停戦発効後の解除だけを失敗させ、交戦・経過・メモリが一緒に戻ることを確認。
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE TRIGGER fail_relief BEFORE DELETE ON cell_encirclement
                 WHEN OLD.cell_idx={i} AND NOT EXISTS(
                     SELECT 1 FROM diplomacy_wars WHERE faction_a=2 AND faction_b=3)
                 BEGIN SELECT RAISE(ABORT, 'rollback relief'); END"
            ))).execute(&state.pool).await.unwrap();
            let error = state.execute_hourly_tick(true).await.unwrap_err();
            assert!(error.contains("rollback relief"), "{error}");
            let saved: (i64, i64) = sqlx::query_as(
                "SELECT ticks, (SELECT COUNT(*) FROM diplomacy_wars WHERE faction_a=2 AND faction_b=3)
                 FROM cell_encirclement WHERE cell_idx=?",
            ).bind(i as i64).fetch_one(&state.pool).await.unwrap();
            assert_eq!(saved, (8, 1));
            assert_eq!(state.board.read().cell_encirclement[&i].ticks, 8);
            sqlx::query("DROP TRIGGER fail_relief").execute(&state.pool).await.unwrap();
        }
        state.execute_hourly_tick(true).await.unwrap();
        if !treaty_cession {
            let b = state.board.read();
            assert_eq!(b.cell_encirclement[&b.idx(30, 30)].ticks, 5);
        }
        let expected = (cut > 0).then_some(9);
        let logs: Vec<String> = sqlx::query_scalar("SELECT summary FROM player_logs")
            .fetch_all(&state.pool)
            .await
            .unwrap();
        assert_eq!(
            state.board.read().cells[i - 50].faction_id,
            if treaty_cession { 1 } else { 2 },
            "{logs:?}"
        );
        assert_eq!(
            state
                .board
                .read()
                .cell_encirclement
                .get(&i)
                .map(|e| e.ticks),
            expected
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT ticks FROM cell_encirclement WHERE cell_idx=?")
                .bind(i as i64)
                .fetch_optional(&state.pool)
                .await
                .unwrap(),
            expected.map(i64::from)
        );
        if cut == 0 {
            let (from, to) = if treaty_cession { (1, 2) } else { (2, 1) };
            let offer = ok(api::propose_cession(
                ConnectInfo(addr),
                State(state.clone()),
                headers(from),
                Json(api::CessionProposePayload {
                    target_faction_id: to,
                    mode: "partial".into(),
                    spans: vec![[6, 10, 10]],
                    expected_core_count: Some(0),
                }),
            )
            .await)
            .await;
            ok(api::respond_cession(
                ConnectInfo(addr),
                State(state.clone()),
                headers(to),
                Path(offer["id"].as_i64().unwrap()),
                Json(api::CessionRespondPayload {
                    accept: true,
                    expire_if_empty: false,
                    confirmation_token: None,
                    accepted_debt_floor: None,
                }),
            )
            .await)
            .await;
            assert_eq!(state.board.read().cells[i - 50].faction_id, to as u16);
            assert!(!state.board.read().cell_encirclement.contains_key(&i));
            state.execute_hourly_tick(true).await.unwrap();
            let b = state.board.read();
            assert_eq!(b.cells[i].faction_id, 3);
            assert_eq!(b.cell_encirclement[&i].ticks, 1);
        }
    }
}

#[tokio::test]
async fn conditional_cession_updates_joint_port_supply_in_another_campaign() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};
    for opens in [true, false] {
        let state = setup_conditional_ceasefire_state().await;
        state.game_rules.write().supply_cut_abandon_ticks = 20;
        state.game_rules.write().encirclement_capture_ticks = 10;
        for sql in [
            "DELETE FROM protectorates",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,ever_had_territory,created_at) VALUES(4,1,'E',4,4,7,7,1,'2026')",
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'AC',1)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,3)",
        ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, 1, 4, 3, "2026")
                .await
                .unwrap();
        }
        let (x, from, to) = if opens { (9usize, 2, 1) } else { (8, 1, 2) };
        let center = {
            let mut b = state.board.write();
            let center = b.idx(x, 19);
            for y in 18..=20 {
                for nx in x - 1..=x + 1 {
                    let idx = b.idx(nx, y);
                    let fid = if idx == center { 3 } else { 4 };
                    b.cells[idx].faction_id = fid;
                    b.cells[idx].color_id = fid as u8;
                    b.cells[idx].layers = 1;
                    b.cells[idx].set_core(fid == 4);
                }
            }
            for y in 6..=18 {
                let idx = b.idx(x, y);
                b.cells[idx] = Default::default();
                b.cells[idx].terrain = 0;
            }
            b.clear_terrain_topology();
            b.mark_chunk_dirty(x, 19);
            if opens {
                b.cell_encirclement.insert(
                    center,
                    crate::board::CellEncirclement {
                        owner_faction_id: 3,
                        ticks: 5,
                    },
                );
            }
            center
        };
        if opens {
            sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,?,3,5)")
                .bind(center as i64).execute(&state.pool).await.unwrap();
        }
        let x = x as u16;
        let terms = vec![CeasefireTerm::Cession {
            from_faction_id: from,
            to_faction_id: to,
            spans: vec![[5, x, x]],
            cell_count: 1,
            core_count: 0,
            bbox: Some([x, 5, x, 5]),
        }];
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json) VALUES(1,0,1,2,1,?)")
            .bind(serialize_terms(&terms).unwrap()).execute(&state.pool).await.unwrap();
        for tick in 1..=2 {
            state.execute_hourly_tick(true).await.unwrap();
            let expected = (!opens && tick == 2).then_some(1);
            let db_ticks: Option<i64> =
                sqlx::query_scalar("SELECT ticks FROM cell_encirclement WHERE cell_idx=?")
                    .bind(center as i64)
                    .fetch_optional(&state.pool)
                    .await
                    .unwrap();
            let b = state.board.read();
            assert_eq!(b.cells[b.idx(x as usize, 5)].faction_id, to as u16);
            assert_eq!(
                b.cell_encirclement.get(&center).map(|e| e.ticks),
                expected,
                "opens={opens} tick={tick}"
            );
            assert_eq!(db_ticks, expected.map(i64::from));
        }
    }
}

#[tokio::test]
async fn conditional_ceasefire_disbands_only_signed_alliance_and_counts_from_effective_tick() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm};
    for changed in [false, true] {
        let state = setup_conditional_ceasefire_state().await;
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'Ally',9)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,3)",
        ] {
            sqlx::query(sql).execute(&state.pool).await.unwrap();
        }
        if changed {
            sqlx::query("UPDATE alliance_members SET designated=1 WHERE faction_id=3")
                .execute(&state.pool).await.unwrap();
        }
        let terms = serialize_terms(&[
            CeasefireTerm::DisbandAlliance { faction_id: 1, alliance_id: 1, alliance_name: "Ally".into() },
            CeasefireTerm::AllianceBan { faction_id: 1, ticks: 2 },
        ]).unwrap();
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json)
                     VALUES(1,0,1,2,1,?)").bind(terms).execute(&state.pool).await.unwrap();
        let (sender, mut rx) = tokio::sync::mpsc::channel(64);
        state.register_ws_user_sender(3, "disband".into(), sender);
        state.init_vapid_keys().await.unwrap();
        let mut pushes = state.take_push_receiver().unwrap();
        sqlx::query("UPDATE alliances SET name='Renamed' WHERE id=1").execute(&state.pool).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT user_id,message FROM user_notifications WHERE title='同盟解散'")
            .fetch_all(&state.pool).await.unwrap();
        let expected = if changed { vec![] } else { vec![3_i64] };
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), expected);
        let mut pushed = Vec::new();
        while let Ok(job) = pushes.try_recv() {
            if job.payload.title == "同盟解散" { pushed.extend(job.user_ids); }
        }
        assert_eq!(pushed, expected);
        let mut received = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if event["title"] == "同盟解散" { received.push(event["message"].clone()); }
            }
        }
        assert_eq!(received.len(), expected.len());
        if !changed {
            assert_eq!(received[0], "所属していた同盟「Renamed」が解散しました。");
            assert_eq!(received[0], rows[0].1);
            let name: String = sqlx::query_scalar("SELECT payload_json->>'name' FROM timelapse_events WHERE kind='alliance_dissolved'")
                .fetch_one(&state.pool).await.unwrap();
            assert_eq!(name, "Renamed");
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM player_logs WHERE summary LIKE '%Renamed%'")
                .fetch_one(&state.pool).await.unwrap();
            assert_eq!(count, 1);
        }
        let result: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM alliances), (SELECT count(*) FROM diplomacy_wars WHERE faction_a=1 AND faction_b=2),
             coalesce((SELECT ban_ticks FROM alliance_cooldowns WHERE faction_id=1),0)")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(result, if changed { (1, 1, 0) } else { (0, 0, 2) });
        if !changed {
            for expected in [1_i64, 0] {
                state.execute_hourly_tick(true).await.unwrap();
                let ticks: i64 = sqlx::query_scalar("SELECT coalesce(max(ban_ticks),0) FROM alliance_cooldowns")
                    .fetch_one(&state.pool).await.unwrap();
                assert_eq!(ticks, expected);
            }
        }
    }
}

#[tokio::test]
async fn earlier_disband_invalidates_whole_later_signed_treaty_after_reopen() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm::*};
    for disband in [true, false] {
        let state = setup_conditional_ceasefire_state().await;
        for sql in [
            "DELETE FROM protectorates",
            "UPDATE factions SET points=100",
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',9)",
            "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id) VALUES(1,1,1,1)",
            "INSERT INTO campaigns(id,season_id,origin,target,started_at) VALUES(1,1,1,3,'2026'),(2,1,1,2,'2026')",
            "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined) VALUES(1,1,'A',1,1,1),(1,3,'C',NULL,0,1),(2,1,'A',1,1,1),(2,2,'B',NULL,0,1)",
            "UPDATE diplomacy_wars SET war_id=2",
            "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES(1,1,3,'2026',1)",
        ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
        let first = if disband { DisbandAlliance { faction_id:1, alliance_id:1, alliance_name:"X".into() } }
            else { AllianceBan { faction_id:3, ticks:5 } };
        let second = [
            Cession { from_faction_id:1,to_faction_id:2,spans:vec![[5,8,8]],cell_count:1,core_count:0,bbox:Some([8,5,8,5]) },
            PointTransfer { from_faction_id:1,to_faction_id:2,amount:13 },
            PointTransfer { from_faction_id:1,to_faction_id:2,amount:7 },
            AllianceBan { faction_id:2,ticks:10 },
        ];
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json)
            VALUES(1,1,1,3,1,?),(1,2,1,2,1,?)")
            .bind(serialize_terms(&[first]).unwrap()).bind(serialize_terms(&second).unwrap())
            .execute(&state.pool).await.unwrap();
        sqlx::query("INSERT INTO peace_signatures SELECT rowid,1,2 FROM ceasefire_schedules WHERE war_id=2")
            .execute(&state.pool).await.unwrap();
        let due = crate::db::ceasefires::due_schedules(&state.pool,1,1).await.unwrap();
        assert_eq!(due.len(),2);
        assert!(due.iter().all(|r| r.5 && r.4.as_deref().is_some_and(|s| s!="[]")));
        let initial = state.board.read().extract_chunk_bytes(0);
        crate::db::save_chunks_batch(&state.pool,1,&[(0,initial)]).await.unwrap();
        state.execute_hourly_tick(true).await.unwrap();
        let path = std::env::temp_dir().join(format!("signed-{}.db",rand::random::<u64>()));
        sqlx::query("VACUUM INTO ?").bind(path.to_str().unwrap()).execute(&state.pool).await.unwrap();
        let db = crate::db::init_db(&path).await.unwrap();
        let chunk: Vec<u8> = sqlx::query_scalar("SELECT data FROM chunks WHERE chunk_id=0").fetch_one(&db).await.unwrap();
        {
            let board = state.board.read();
            assert_eq!(board.cells[board.idx(8,5)].faction_id, if disband {1} else {2});
            assert_eq!(chunk,board.extract_chunk_bytes(0));
        }
        let result: (i64,i64,i64,i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM diplomacy_wars),
            (SELECT count(*) FROM diplomacy_wars WHERE war_id=1),(SELECT points FROM factions WHERE id=1),
            (SELECT count(*) FROM alliance_cooldowns WHERE faction_id=2),
            (SELECT count(*) FROM player_logs WHERE summary LIKE '%停戦不成立%')")
            .fetch_one(&db).await.unwrap();
        assert_eq!(result, if disband {(1,0,100,0,1)} else {(0,0,80,1,0)});
        db.close().await;
        std::fs::remove_file(path).unwrap();
    }
}

#[tokio::test]
async fn same_treaty_disband_allows_protectorate_unless_leader_changed() {
    use crate::db::ceasefire_terms::{serialize_terms, CeasefireTerm::*};
    for changed in [false,true] {
        let state = setup_conditional_ceasefire_state().await;
        for sql in [
            "DELETE FROM protectorates",
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',9)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,3)",
        ] { sqlx::query(sql).execute(&state.pool).await.unwrap(); }
        let terms = [
            Protectorate { suzerain_faction_id:1,protectorate_faction_id:2 },
            DisbandAlliance { faction_id:2,alliance_id:1,alliance_name:"X".into() },
        ];
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::ceasefire_terms::validate_protectorate_terms_for_schedule_with_deltas(
            &mut db,1,&terms,5,5,1,None,crate::db::ceasefire_terms::JointScope { war:0, signed:None })
            .await.unwrap();
        drop(db);
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json)
            VALUES(1,0,1,2,1,?)").bind(serialize_terms(&terms).unwrap()).execute(&state.pool).await.unwrap();
        if changed {
            sqlx::query("UPDATE alliance_members SET designated=1 WHERE faction_id=3").execute(&state.pool).await.unwrap();
        }
        state.execute_hourly_tick(true).await.unwrap();
        let result: (i64,i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM diplomacy_wars),
            (SELECT count(*) FROM alliances),(SELECT count(*) FROM protectorates WHERE suzerain_faction_id=1 AND protectorate_faction_id=2)")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(result,if changed {(1,1,0)} else {(0,0,1)});
    }
}

use super::*;

fn paint(x: u16, y: u16) -> ClientActionMsg {
    ClientActionMsg {
        x,
        y,
        mode: ActionMode::Paint,
        color_id: 1,
        confirm_war: None,
        expected_faction_id: Some(1),
        condition: None,
    }
}

#[tokio::test]
async fn inland_paint_skips_support_reads() {
    use crate::db::support::SUPPORT_READS;
    let pool = setup_alliance_paint().await.pool.clone();
    sqlx::raw_sql(
        "WITH RECURSIVE ids(n) AS (VALUES(6) UNION ALL SELECT n+1 FROM ids WHERE n<103)
         INSERT INTO alliance_members(alliance_id,season_id,faction_id) SELECT 2,1,n FROM ids;
         WITH RECURSIVE ids(n) AS (VALUES(10) UNION ALL SELECT n+1 FROM ids WHERE n<38)
         INSERT INTO users(id,username,password_hash,ap,faction_id,created_at)
         SELECT n,'paint'||n,'h',100,1,datetime('now') FROM ids;
         INSERT INTO faction_members(faction_id,user_id,joined_at)
         SELECT 1,id,created_at FROM users WHERE id>=10;
         UPDATE factions SET core_count=200,territory_count=200 WHERE id=1;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for x in 100..300 {
        let idx = board.idx(x, 100);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, 100);
    }
    // 無関係な第三国の経過を保持したまま、実際の確定入口を1000回通す。
    for i in 400_000..500_000 {
        board.cells[i].faction_id = 4;
        board.cells[i].layers = 1;
        board.cell_encirclement.insert(i, crate::board::CellEncirclement {
            owner_faction_id: 4, ticks: 2,
        });
    }
    let state = AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    crate::ws::action::PREWARM_READS.scope(std::cell::Cell::new(0), async {
    SUPPORT_READS
        .scope(std::cell::Cell::new(0), async {
            crate::board::PROGRESS_READS.set(0);
            for i in 0..1000u16 {
                let n = i % 30;
                let uid = if n == 0 { 1 } else { i64::from(n) + 9 };
                let result = process_cell_action_for_user(
                    &state,
                    &format!("127.0.0.{}", n + 1),
                    uid,
                    paint(100 + i % 200, 101 + i / 200),
                )
                .await;
                assert_eq!(
                    result[1],
                    STATUS_OK,
                    "{i} {:?}",
                    String::from_utf8_lossy(&result)
                );
            }
            // 30人が同時に別の空き地を取得。書込の直列化を実入口で通す。
            let state = &state;
            let gate = Arc::new(tokio::sync::Barrier::new(30));
            let requests = (0..30u16).map(|n| {
                let gate = gate.clone();
                async move {
                    gate.wait().await;
                    let uid = if n == 0 { 1 } else { i64::from(n) + 9 };
                    let response = process_cell_action_for_user(
                        state, &format!("127.0.0.{}", n + 1), uid, paint(100 + n, 99),
                    ).await;
                    assert_eq!(response[1], STATUS_OK, "{n} {:?}", String::from_utf8_lossy(&response));
                }
            });
            futures_util::future::join_all(requests).await;
            assert_eq!(crate::board::PROGRESS_READS.get(), 0);
            assert_eq!(state.board.read().cell_encirclement.len(), 100_000);
            assert_eq!(SUPPORT_READS.with(std::cell::Cell::get), 0);
        })
        .await;
        assert_eq!(crate::ws::action::PREWARM_READS.with(std::cell::Cell::get),0);
    }).await;
}

#[tokio::test]
async fn disabled_attack_support_keeps_joint_ports_until_diplomacy_changes() {
    let pool = setup_alliance_paint().await.pool.clone();
    let mut terrain = vec![1; 100 * 100];
    terrain[200..300].fill(0);
    let mut board = Board::from_terrain(100, 100, &terrain);
    for (x, y, fid, core) in [
        (5, 10, 1, true),
        (4, 3, 1, false),
        (5, 3, 2, true),
        (4, 1, 3, true),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(core);
        board.mark_chunk_dirty(x, y);
    }
    let state = AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let msg = ClientActionMsg {
        condition: Some(PaintCondition {
            disable_alliance_support: true,
            ..Default::default()
        }),
        ..paint(4, 3)
    };
    let reinforce = || process_cell_action_for_user(&state, "127.0.0.1", 1, msg);
    sqlx::raw_sql(
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
         VALUES (1,1,2,'',1),(1,2,3,'',1);
         INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         SELECT 1,faction_id,'ally',id,1,1 FROM alliance_members WHERE alliance_id=1;",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let before = state.snapshot_version.load(Ordering::Acquire);
    assert_eq!(reinforce().await[1], STATUS_OK);
    assert_eq!(state.snapshot_version.load(Ordering::Acquire),before+1);
    assert!(state.preview_unchanged(before, [1].into_iter()));
    sqlx::query("DELETE FROM diplomacy_wars WHERE faction_b=3")
        .execute(&state.pool)
        .await
        .unwrap();
    // 共同敵との戦争終了後も同盟関係が続く間は平時補給で重ね塗り可能
    assert_eq!(reinforce().await[1], STATUS_OK);
    sqlx::raw_sql(
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES (1,2,3,'',1);
         DELETE FROM alliance_members WHERE faction_id=3;"
    ).execute(&state.pool).await.unwrap();
    assert_eq!(reinforce().await[1], STATUS_ERROR);
    sqlx::raw_sql(
        "INSERT INTO protectorates(id,season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES (1,1,3,1,'2026');
         UPDATE war_members SET protectorate_id=1 WHERE fid=3;"
    ).execute(&state.pool).await.unwrap();
    assert_eq!(reinforce().await[1], STATUS_OK);
    sqlx::query("DELETE FROM protectorates WHERE id=1")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(reinforce().await[1], STATUS_ERROR);
}

#[tokio::test]
async fn inland_bridge_opens_remote_joint_port_on_manual_commit() {
    let pool = setup_alliance_paint().await.pool.clone();
    let mut terrain = vec![1; 100 * 100];
    terrain[200..300].fill(0);
    let mut board = Board::from_terrain(100, 100, &terrain);
    for (x, y, fid, core) in [
        (4, 5, 1, true), (4, 3, 1, false), (80, 1, 3, false),
        (81, 1, 2, true), (90, 9, 3, true), (5, 4, 2, true),
    ] {
        let i = board.idx(x, y);
        board.cells[i].faction_id = fid;
        board.cells[i].layers = 1;
        board.cells[i].color_id = fid as u8;
        board.cells[i].set_core(core);
        board.mark_chunk_dirty(x, y);
    }
    board.cell_encirclement.insert(180, crate::board::CellEncirclement { owner_faction_id: 3, ticks: 2 });
    sqlx::raw_sql(
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
         VALUES (1,1,2,'',1),(1,2,3,'',1);
         INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         SELECT 1,faction_id,'ally',id,1,1 FROM alliance_members WHERE alliance_id=1;
         UPDATE factions SET initial_core_used=100, territory_count=2, core_count=1 WHERE id IN (1,3);
         INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,180,3,2);",
    ).execute(&pool).await.unwrap();
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let state = std::sync::Arc::new(state);
    let get = || crate::api::get_board_encirclement(
        axum::extract::ConnectInfo("127.0.0.1:42".parse().unwrap()),
        axum::extract::State(state.clone()), Default::default(),
    );
    let before = axum::body::to_bytes(get().await.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&before).contains("[180,3,2]"));
    let mut events = state.broadcast_tx.subscribe();
    for x in [89, 91] {
        let reply = process_cell_action_for_user(&state, "127.0.0.3", 3, ClientActionMsg {
            expected_faction_id: Some(3), color_id: 3, ..paint(x, 9)
        }).await;
        assert_eq!(reply[1], STATUS_OK);
        while let Ok(frame) = events.try_recv() {
            assert!(!String::from_utf8_lossy(&frame).contains("encirclement_changed"));
        }
    }
    let response = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(4, 4)).await;
    assert_eq!(response[1], STATUS_OK);
    assert!(state.board.read().cell_encirclement.is_empty());
    let after = axum::body::to_bytes(get().await.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&after).unwrap();
    assert_eq!(json["supply_cut_cells"], serde_json::json!([]));
    assert_eq!(json["cells"], serde_json::json!([]));
    let mut versions = Vec::new();
    while let Ok(frame) = events.try_recv() {
        let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        if event["type"] == "encirclement_changed" { versions.push(event["board_version"].clone()); }
    }
    assert_eq!(versions, vec![json["board_version"].clone()]);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM cell_encirclement WHERE cell_idx=180")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(remaining, 0);

    // 開通中は遠隔領土を補強できる。敵が橋を奪った後は同じ操作が拒否される。
    let reinforce = || process_cell_action_for_user(&state, "127.0.0.3", 3, ClientActionMsg {
        expected_faction_id: Some(3), color_id: 3, ..paint(80, 1)
    });
    assert_eq!(reinforce().await[1], STATUS_OK);
    let cut = process_cell_action_for_user(&state, "127.0.0.2", 2, ClientActionMsg {
        expected_faction_id: Some(2), color_id: 2, ..paint(4, 4)
    }).await;
    assert_eq!(cut[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&cut));
    {
        let board = state.board.read();
        assert_eq!(board.cells[404].faction_id, 2);
        assert!(!board.cells[304].is_core());
        assert!(!board.cells[180].is_core());
    }
    assert_eq!(reinforce().await[1], STATUS_ERROR);
}

#[tokio::test]
async fn manual_port_checks_follow_factions_instead_of_border_length() {
    for n in [1, 1000] {
        for port in [false, true] {
            let pool = setup_alliance_paint().await.pool.clone();
            let mut terrain = vec![1; 100_000];
            terrain[2000..3000].fill(0);
            let mut board = Board::from_terrain(1000, 100, &terrain);
            let mut put = |x, y, fid, core| {
                let i = board.idx(x, y);
                board.cells[i].faction_id = fid;
                board.cells[i].layers = 1;
                board.cells[i].color_id = fid as u8;
                board.cells[i].set_core(core);
                board.mark_chunk_dirty(x, y);
            };
            for x in 0..n {
                put(x, 0, 2, true);
                put(x, 1, 3, false);
            }
            put(4, 5, 1, true);
            if port { put(4, 3, 1, false); }
            put(90, 9, 3, true);
            board.cell_encirclement.insert(1000, crate::board::CellEncirclement { owner_faction_id: 3, ticks: 2 });
            sqlx::raw_sql(
                "WITH RECURSIVE ids(n) AS (VALUES(6) UNION ALL SELECT n+1 FROM ids WHERE n<14)
                 INSERT INTO alliance_members(alliance_id,season_id,faction_id) SELECT 1,1,n FROM ids;
                 INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
                 SELECT 1,min(2,faction_id),max(2,faction_id),'',1 FROM alliance_members WHERE alliance_id=1;
                 INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
                 SELECT 1,faction_id,'ally',id,1,1 FROM alliance_members WHERE alliance_id=1;
                 UPDATE factions SET initial_core_used=100, territory_count=2, core_count=1 WHERE id IN (1,3);
                 INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(1,1000,3,2);",
            ).execute(&pool).await.unwrap();
            let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
            *state.phase_override.write() = Some(SeasonPhase::Active);
            crate::board::MANUAL_PORT_CHECKS.set(0);
            let response = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(4, 4)).await;
            assert_eq!(response[1], STATUS_OK);
            assert_eq!(crate::board::MANUAL_PORT_CHECKS.get(), if port { 2 } else { 11 });
            assert_eq!(state.board.read().cell_encirclement.is_empty(), port);
        }
    }
}

#[tokio::test]
async fn scoped_campaign_shares_enemy_groups() {
    use crate::db::support::{load_in_tx, load_scoped_in_tx, SCOPED_COUNTS};
    let pool = setup_alliance_paint().await.pool.clone();
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "DELETE FROM alliance_members;
         WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<30)
         INSERT INTO alliance_members(alliance_id,season_id,faction_id) SELECT 1+(n>15),1,n FROM ids;
         INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
         SELECT 1,a.faction_id,b.faction_id,'',1 FROM alliance_members a CROSS JOIN alliance_members b
         WHERE a.alliance_id=1 AND b.alliance_id=2;
         INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         SELECT 1,faction_id,'ally',id,alliance_id=1,1 FROM alliance_members;",
    ).execute(&mut *tx).await.unwrap();
    let excluded = Default::default();
    let full = load_in_tx(&mut tx, 1, &excluded).await.unwrap();
    assert_eq!(full.keys().filter(|k| k.1 != 0).count(), 450);
    assert_eq!(full.keys().filter(|k| k.1 == 0).count(), 30);
    SCOPED_COUNTS.scope(std::cell::Cell::default(), async {
        for _ in 0..10 {
            let local = load_scoped_in_tx(&mut tx, 1, &excluded, Some(&[1])).await.unwrap();
            assert_eq!(local.keys().filter(|k| k.1 != 0).count(), 30);
            assert_eq!(local.keys().filter(|k| k.1 == 0).count(), 1);
            assert!(local.contains_key(&(1, 0)));
            assert!(Arc::ptr_eq(&local[&(16, 1)], &local[&(30, 1)]));
            for (pair, ids) in local {
                assert!(pair.0 == 1 || pair.1 == 1);
                assert_eq!(full[&pair], ids);
            }
        }
        assert_eq!(SCOPED_COUNTS.with(std::cell::Cell::get), (310, 170));
        // 同じ戦役の別の交戦を追加しても、対象の組やソート回数は増えない。
        sqlx::raw_sql(
            "INSERT INTO alliance_members(alliance_id,season_id,faction_id) VALUES (1,1,31),(2,1,32);
             INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
             SELECT 1,faction_id,'ally',id,alliance_id=1,1 FROM alliance_members WHERE faction_id>=31;
             INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES(1,31,32,'',1);",
        ).execute(&mut *tx).await.unwrap();
        let extended = load_scoped_in_tx(&mut tx, 1, &excluded, Some(&[1])).await.unwrap();
        assert_eq!(extended.keys().filter(|k| k.1 != 0).count(), 30);
        assert_eq!(extended.keys().filter(|k| k.1 == 0).count(), 1);
        assert_eq!(SCOPED_COUNTS.with(std::cell::Cell::get), (341, 187));
    }).await;
    tx.commit().await.unwrap();

    // 同じ戦役を実WSの連続取得からも通す。遠隔の共同参戦国3には港がない。
    let mut board = Board::from_terrain(100, 100, &vec![1; 10_000]);
    for (x, y, fid, core) in [(10, 10, 1, true), (80, 80, 3, false), (90, 90, 3, true), (81, 80, 16, true)] {
        let i = board.idx(x, y);
        board.cells[i].faction_id = fid;
        board.cells[i].color_id = fid as u8;
        board.cells[i].layers = 1;
        board.cells[i].set_core(core);
        board.mark_chunk_dirty(x, y);
    }
    board.cell_encirclement.insert(8080, crate::board::CellEncirclement { owner_faction_id: 3, ticks: 2 });
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().supply_cut_abandon_ticks = 10;
    SCOPED_COUNTS.scope(std::cell::Cell::default(), async {
        for x in 11..=15 {
            let result = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(x, 10)).await;
            assert_eq!(result[1], STATUS_OK, "{:?}", String::from_utf8_lossy(&result));
            assert_eq!(state.board.read().cell_encirclement[&8080].ticks, 2);
        }
        assert_eq!(SCOPED_COUNTS.with(std::cell::Cell::get), (155, 85));
    }).await;
}

#[tokio::test]
async fn hourly_tick_waits_for_prepared_inland_paint() {
    let state = setup_alliance_paint().await;
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let _hook = crate::ws::action::paint::install_before_apply_paint_tx_hook(
        &state,
        entered.clone(),
        proceed.clone(),
    );
    let action = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(9, 10));
    let tick = async {
        entered.notified().await;
        let tick = state.execute_hourly_tick(true);
        tokio::pin!(tick);
        tokio::select! {
            biased;
            _ = &mut tick => panic!("塗り確定前にTickが完了"),
            _ = std::future::ready(()) => {}
        }
        assert!(state.action_mutex.idle_generation().is_none());
        proceed.notify_one();
        tick.await.unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(action, tick)
    })
    .await
    .unwrap();
    assert_eq!(result[1], STATUS_OK);
    let board = state.board.read();
    assert_eq!(board.cells[board.idx(9, 10)].faction_id, 1);
}

#[tokio::test]
async fn neutral_claim_keeps_allied_core_distance_discount() {
    let state = setup_alliance_paint().await;
    state.cost_config.write().core_distance_threshold = 1;
    // 自国中核(19,10)から3マス、同盟中核(15,10)から1マス。
    {
        let mut board = state.board.write();
        for x in [17, 18] {
            let i = board.idx(x, 10);
            board.cells[i].faction_id = 1;
            board.cells[i].layers = 1;
            board.mark_chunk_dirty(x, 10);
        }
    }
    let result = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(16, 10)).await;
    assert_eq!(result[1], STATUS_OK);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap, 100 - i64::from(state.cost_config.read().claim_cost));
}

#[tokio::test]
async fn diagnostic_api_and_ws_port_work_is_independent_of_border_length() {
    use axum::{extract::{ConnectInfo, Query, State}, http::HeaderMap};
    use crate::board::REQUEST_PORT_CHECKS;
    for port in [false, true] {
        let mut baseline = None;
        for n in [1, 1000] {
            let pool = setup_alliance_paint().await.pool.clone();
            sqlx::raw_sql(
                "WITH RECURSIVE ids(n) AS (VALUES(6) UNION ALL SELECT n+1 FROM ids WHERE n<14)
                 INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,territory_count,core_count,ever_had_territory)
                 SELECT n,1,'ally'||n,n,n,'',1,1,1 FROM ids UNION ALL SELECT 60003,1,'defender',15,60003,'',2,1,1;
                 DELETE FROM alliance_members WHERE faction_id=4;
                 INSERT INTO alliance_members(alliance_id,season_id,faction_id)
                 SELECT 2,1,id FROM factions WHERE id>=6;
                 INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
                 SELECT 1,1,faction_id,'',1 FROM alliance_members WHERE alliance_id=2;
                 INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
                 SELECT 1,faction_id,'ally',id,0,1 FROM alliance_members WHERE alliance_id=2;
                 INSERT INTO war_members(war_id,fid,name,seat,attacking,joined) VALUES(1,1,'att',NULL,1,1);
                 UPDATE users SET ap=7 WHERE id=1;",
            ).execute(&pool).await.unwrap();
            let board = crate::board::diagnostic_board(n, 60003, port);
            let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
            *state.phase_override.write() = Some(SeasonPhase::Active);
            state.game_rules.write().encirclement_capture_ticks = 5;
            crate::board::REQUEST_SCANS.store(0, Ordering::Relaxed);
            REQUEST_PORT_CHECKS.store(0, Ordering::Relaxed);
            let resp = crate::api::get_board_cell(
                ConnectInfo("127.0.0.1:41111".parse().unwrap()), State(state.clone()),
                HeaderMap::new(), Query(crate::api::BoardCellQuery { x: 0, y: 1 }),
            ).await;
            let json: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(json["encirclement"]["has_sea_supply"], port, "{json}");
            if !port { assert_eq!(json["encirclement"]["capturing_faction_id"], 1); }
            assert_eq!(crate::board::REQUEST_SCANS.load(Ordering::Relaxed),1);
            let api = REQUEST_PORT_CHECKS.swap(0, Ordering::Relaxed);
            let response = process_cell_action_for_user(&state, "127.0.0.1", 1, paint(0, 1)).await;
            let ws = REQUEST_PORT_CHECKS.swap(0, Ordering::Relaxed);
            eprintln!("n={n} port={port} api={api} ws={ws}");
            assert_eq!(response[1], if port { STATUS_ERROR } else { STATUS_OK }, "{response:?}");
            assert!(api > 0 && ws > 0);
            assert_eq!(*baseline.get_or_insert((api, ws)), (api, ws));
            if port && n == 1000 {
                // 同じ共同参戦関係で内陸の1万マスを独立した敵2国で囲む。
                let pool = state.pool.clone();
                sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
                    VALUES(1,4,60003,'2026',2)").execute(&pool).await.unwrap();
                let mut inland = Board::from_terrain(1000,500,&vec![1;500000]);
                for y in 0..102 {
                    for x in 0..102 {
                        let c = &mut inland.cells[y*1000+x];
                        c.faction_id = if x == 101 { 4 } else if x == 0 || y == 0 || y == 101 { 1 } else { 60003 };
                        c.layers = 1;
                        inland.mark_chunk_dirty(x,y);
                    }
                }
                inland.cells[450450].faction_id = 60003;
                inland.cells[450450].layers = 1;
                inland.cells[450450].set_core(true);
                inland.mark_chunk_dirty(450,450);
                let state = Arc::new(AppState::new(test_config(),pool,inland,MapGenParams::default_with_seed(1),1));
                state.game_rules.write().encirclement_capture_ticks = 5;
                crate::board::REQUEST_SCANS.store(0,Ordering::Relaxed);
                let resp = crate::api::get_board_cell(
                    ConnectInfo("127.0.0.1:41112".parse().unwrap()), State(state),
                    HeaderMap::new(), Query(crate::api::BoardCellQuery { x: 50, y: 50 }),
                ).await;
                assert_eq!(resp.status(),axum::http::StatusCode::OK);
                let json:serde_json::Value = serde_json::from_slice(
                    &axum::body::to_bytes(resp.into_body(),65536).await.unwrap()).unwrap();
                assert!(json["encirclement"].is_null(),"{json}");
                assert_eq!(crate::board::REQUEST_SCANS.load(Ordering::Relaxed),1);
                assert_eq!(REQUEST_PORT_CHECKS.load(Ordering::Relaxed),0);
            }
        }
    }
}

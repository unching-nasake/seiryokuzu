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
         WITH RECURSIVE ids(n) AS (VALUES(10) UNION ALL SELECT n+1 FROM ids WHERE n<24)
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
    let state = AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    SUPPORT_READS
        .scope(std::cell::Cell::new(0), async {
            for i in 0..200u16 {
                let n = i % 15;
                let uid = if n == 0 { 1 } else { i64::from(n) + 9 };
                let result = process_cell_action_for_user(
                    &state,
                    &format!("127.0.0.{}", n + 1),
                    uid,
                    paint(100 + i, 101),
                )
                .await;
                assert_eq!(
                    result[1],
                    STATUS_OK,
                    "{i} {:?}",
                    String::from_utf8_lossy(&result)
                );
            }
            assert_eq!(SUPPORT_READS.with(std::cell::Cell::get), 0);
        })
        .await;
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
    assert_eq!(reinforce().await[1], STATUS_OK);
    sqlx::query("DELETE FROM diplomacy_wars WHERE faction_b=3")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(reinforce().await[1], STATUS_ERROR);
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

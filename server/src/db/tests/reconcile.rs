use super::super::*;
use crate::board::Board;
use crate::map_gen::MapGenParams;
use chrono::Utc;

#[tokio::test]
async fn reconcile_board_and_db_on_startup_repairs_ghost_territory_stats_and_orphans() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 55,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // 有効勢力1の領土を2マス（うち1マス中核）配置
    let i1 = board.idx(10, 10);
    board.cells[i1].faction_id = 1;
    board.cells[i1].color_id = 3;
    board.cells[i1].layers = 1;
    board.cells[i1].set_core(true);
    let i2 = board.idx(11, 10);
    board.cells[i2].faction_id = 1;
    board.cells[i2].color_id = 3;
    board.cells[i2].layers = 1;
    // 削除済み勢力99の幽霊領土と旧中核履歴を配置
    let ig = board.idx(60, 60);
    board.cells[ig].faction_id = 99;
    board.cells[ig].color_id = 12;
    board.cells[ig].layers = 2;
    board.cells[ig].set_core(true);
    board.cells[ig].old_core_faction = 88;
    board.cells[ig].set_old_core_ttl(5);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    let now = now_rfc3339();
    // 勢力1の統計はわざとズレた値にしておく
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, 1, 'F1', 3, 1, 99, 50, 1, 0, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    // 正常ユーザー1、無効勢力所属ユーザー2
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 1, ?), (2, 'u2', 'h', 10, 99, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    // 正常メンバー + 孤立メンバー（存在しないユーザー999・旧勢力99）
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (99, 2, ?), (1, 999, ?)")
        .bind(&now)
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    // 孤立参加申請
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (99, 2, ?), (1, 999, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    let ap_cfg = crate::state::ApConfig::default();
    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
        .await
        .unwrap();

    // 幽霊領土がメモリとDBの両方でクリアされていること
    assert_eq!(board.cells[ig].faction_id, 0);
    assert_eq!(board.cells[ig].old_core_faction, 0);
    assert_eq!(board.cells[ig].old_core_ttl(), 0);
    assert!(board.dirty_chunk_ids().is_empty());

    let (reloaded, _) = load_or_init_board(&pool, 1, None).await.unwrap();
    assert_eq!(reloaded.cells[ig].faction_id, 0);
    assert_eq!(reloaded.cells[i1].faction_id, 1);

    // 勢力1の統計が盤面実態 (2, 1, is_extinct=0, ever_had=1) に修復されていること
    let f_stats: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT territory_count, core_count, is_extinct, ever_had_territory FROM factions WHERE id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(f_stats, (2, 1, 0, 1));

    // 不整合ユーザー2と孤立メンバー/参加申請が修復されていること
    let u2_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = 2")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(u2_fid, 0);
    let mem_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_members")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mem_cnt, 1);
    let req_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(req_cnt, 0);
}

#[tokio::test]
async fn reconcile_board_and_db_repairs_members_leaders_diplomacy_sea_and_preserves_pending_extinct() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 77,
    };
    let mut terrain = vec![1u8; 250 * 250];
    terrain[0] = 0; // (0, 0) は海
    let mut board = Board::from_terrain(250, 250, &terrain);
    // 海マス (0, 0) に破損セルを配置
    board.cells[0].faction_id = 1;
    board.cells[0].color_id = 5;
    board.cells[0].layers = 3;
    board.cells[0].set_core(true);
    board.cells[0].old_core_faction = 2;
    board.cells[0].set_old_core_ttl(4);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    let now = now_rfc3339();
    // 勢力1: leader_user_id=999（不在）だが副主 user_id=2 が残存、領土0・ever_had=1・is_extinct=0（次Tick滅亡待ち）
    // 勢力2: leader_user_id=888（不在）かつ残存メンバーなし、join_policy=1、保留参加申請あり
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, join_policy, created_at) VALUES (1, 1, 'F1', 1, 999, 0, 0, 0, 1, 0, ?), (2, 1, 'F2', 2, 888, 0, 0, 0, 0, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // user 1 は faction_id=1 なのに faction_members 欠損、user 2 は正規副主、user 3 は無所属で F2 へ申請中
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 1, ?), (2, 'u2', 'h', 30, 1, ?), (3, 'u3', 'h', 30, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (2, 3, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_join_request_cooldowns (season_id, faction_id, user_id, expires_at_unix) VALUES (1, 2, 3, 4102444800)",
    )
    .execute(&pool)
    .await
    .unwrap();

    for sql in [
        "INSERT INTO alliances VALUES (1,1,'A',1),(2,1,'B',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES (1,1,1),(1,2,99),(1,99,2)",
        "INSERT INTO alliance_invites(season_id,alliance_id,faction_id) VALUES (1,1,2),(1,1,99),(1,99,2)",
        "INSERT INTO campaigns(id,season_id,origin,target,started_at) VALUES (1,1,99,2,'t'),(2,1,99,1,'t'),(3,2,1,2,'t')",
        "INSERT INTO war_wait VALUES (2,99,1)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 孤立戦争・停戦提案・停戦期間（無効勢力99を含む）と有効レコード(1, 2)
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at, war_id) VALUES (1, 1, 2, ?, 1), (1, 1, 99, ?, NULL)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at) VALUES (1, 1, 2, 2, ?), (1, 99, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 5, ?), (1, 1, 99, 5, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let ap_cfg = crate::state::ApConfig::default();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,2,1,?)")
        .bind(&now).execute(&pool).await.unwrap();
    for _ in 0..2 {
        reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg).await.unwrap();
        let events: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT faction_a,faction_b,json_extract(payload_json,'$.reason') FROM timelapse_events WHERE kind='protectorate_ended'",
        ).fetch_all(&pool).await.unwrap();
        assert_eq!(events, vec![(2, 1, "extinct".into())]);
    }

    for sql in [
        "SELECT id FROM alliances",
        "SELECT faction_id FROM alliance_members",

    ] {
        assert_eq!(sqlx::query_scalar::<_, i64>(sql).fetch_all(&pool).await.unwrap(), vec![1]);
    }
    // 滅亡処理用の物理席が残っても旧招待から復活できない。
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_invites")
        .fetch_one(&pool).await.unwrap(), 0);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT id FROM campaigns ORDER BY id")
        .fetch_all(&pool).await.unwrap(), vec![1, 3]);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM war_wait")
        .fetch_one(&pool).await.unwrap(), 0);

    // 海マス破損が修復されていること
    assert_eq!(board.cells[0], crate::board::Cell::default());
    let (reloaded, _) = load_or_init_board(&pool, 1, None).await.unwrap();
    assert_eq!(reloaded.cells[0], crate::board::Cell::default());

    // user 1 の欠損 faction_members が補完されていること
    let u1_member: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_members WHERE faction_id = 1 AND user_id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(u1_member, 1);

    // 勢力1のリーダーが副主(user 2)へ移譲され、領土0・ever_had=1のため次Tick滅亡待ち (is_extinct=1) へ修復されること
    let (f1_leader, f1_extinct): (i64, i64) =
        sqlx::query_as("SELECT leader_user_id, is_extinct FROM factions WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(f1_leader, 2);
    assert_eq!(f1_extinct, 1);

    // 勢力2は無人のため leader_user_id=0, join_policy=0 に戻り、申請もクリアされること
    let (f2_leader, f2_policy): (i64, i64) =
        sqlx::query_as("SELECT leader_user_id, join_policy FROM factions WHERE id = 2")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((f2_leader, f2_policy), (0, 0));
    let f2_reqs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = 2")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(f2_reqs, 0);
    let f2_cooldowns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM faction_join_request_cooldowns WHERE faction_id = 2",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(f2_cooldowns, 0);

    // 孤立外交レコードのみ削除され、有効勢力間の外交は残ること
    let wars_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
        .fetch_one(&pool)
        .await
        .unwrap();
    let prop_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals")
        .fetch_one(&pool)
        .await
        .unwrap();
    let truce_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_truces")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(wars_cnt, 1);
    assert_eq!(prop_cnt, 1);
    assert_eq!(truce_cnt, 1);
}

#[tokio::test]
async fn startup_discards_only_waiting_progress_and_persists_on_reopen() {
    let path = std::env::temp_dir().join(format!("seiryokuzu_{}.db", rand::random::<u64>()));
    let pool = init_db(&path).await.unwrap();
    let params = MapGenParams {
        width: 250,
        height: 250,
        ..MapGenParams::default_with_seed(1)
    };
    let mut board = Board::from_terrain(250, 250, &vec![1; 250 * 250]);
    for (idx, fid) in [1, 1, 1, 2].into_iter().enumerate() {
        let cell = &mut board.cells[idx];
        cell.faction_id = fid;
        cell.layers = 1;
        cell.color_id = fid as u8;
        cell.set_core(idx == 0 || idx == 3);
    }
    board.cells[1].old_core_faction = 2;
    board.cells[1].set_old_core_ttl(3);
    board.cells[1].set_assimilation_ticks(9);
    board.cells[2].set_assimilation_ticks(8);
    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    for id in [1, 2] {
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, ?)")
            .bind(id).bind(format!("F{id}")).bind(id).bind(id).bind(now_rfc3339())
            .execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    pool.close().await;

    let pool = init_db(&path).await.unwrap();
    let (mut loaded, _) = load_or_init_board(&pool, 1, None).await.unwrap();
    assert_eq!(loaded.cells[1].assimilation_ticks(), 9);
    reconcile_board_and_db_on_startup(&pool, 1, &mut loaded, &crate::state::ApConfig::default())
        .await.unwrap();
    board.cells[1].set_assimilation_ticks(0);
    assert_eq!(loaded.cells[..4], board.cells[..4]);
    pool.close().await;

    let pool = init_db(&path).await.unwrap();
    let (saved, _) = load_or_init_board(&pool, 1, None).await.unwrap();
    pool.close().await;
    crate::state::remove_test_db(&path).await;
    assert_eq!(saved.cells[..4], board.cells[..4]);
}

#[tokio::test]
async fn reconcile_board_and_db_repairs_corrupted_core_assimilation_and_old_core_flags() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 1) 空き地 (10, 10) に中核・同化・層数・色のゴミが残っている
    let idx_empty_dirty = board.idx(10, 10);
    board.cells[idx_empty_dirty].color_id = 5;
    board.cells[idx_empty_dirty].layers = 2;
    board.cells[idx_empty_dirty].set_core(true);
    board.cells[idx_empty_dirty].set_assimilation_ticks(3);

    // 2) 有効勢力1の中核 (11, 10) に同化・旧中核履歴が残っている
    let idx_core_dirty = board.idx(11, 10);
    board.cells[idx_core_dirty].faction_id = 1;
    board.cells[idx_core_dirty].color_id = 3;
    board.cells[idx_core_dirty].layers = 1;
    board.cells[idx_core_dirty].set_core(true);
    board.cells[idx_core_dirty].set_assimilation_ticks(4);
    board.cells[idx_core_dirty].old_core_faction = 1;
    board.cells[idx_core_dirty].set_old_core_ttl(2);

    // 3) 旧中核履歴の片側破損: old_core_faction == 0 なのに ttl > 0
    let idx_half_ttl = board.idx(12, 10);
    board.cells[idx_half_ttl].set_old_core_ttl(5);

    // 4) 旧中核履歴の片側破損: 有効勢力1を指しているが ttl == 0
    let idx_half_fac = board.idx(13, 10);
    board.cells[idx_half_fac].old_core_faction = 1;
    board.cells[idx_half_fac].set_old_core_ttl(0);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = now_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 3, 1, 1, 1, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    let ap_cfg = crate::state::ApConfig::default();
    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
        .await
        .unwrap();

    let c1 = board.cells[idx_empty_dirty];
    assert_eq!((c1.faction_id, c1.color_id, c1.layers, c1.is_core(), c1.assimilation_ticks()), (0, 0, 0, false, 0));

    let c2 = board.cells[idx_core_dirty];
    assert_eq!((c2.faction_id, c2.is_core(), c2.assimilation_ticks(), c2.old_core_faction, c2.old_core_ttl()), (1, true, 0, 0, 0));

    let c3 = board.cells[idx_half_ttl];
    assert_eq!((c3.old_core_faction, c3.old_core_ttl()), (0, 0));

    let c4 = board.cells[idx_half_fac];
    assert_eq!((c4.old_core_faction, c4.old_core_ttl()), (0, 0));

    let (reloaded, _) = load_or_init_board(&pool, 1, None).await.unwrap();
    assert_eq!(reloaded.cells[idx_empty_dirty], c1);
    assert_eq!(reloaded.cells[idx_core_dirty], c2);
    assert_eq!(reloaded.cells[idx_half_ttl], c3);
    assert_eq!(reloaded.cells[idx_half_fac], c4);
}

#[tokio::test]
async fn reconcile_startup_step_3e_repairs_auto_paint_strategies_and_targets() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    for (fid, x) in [(1u16, 10usize), (2u16, 20usize), (3u16, 30usize)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 1, 1, 1, ?), (2, 1, 'F2', 2, 2, 1, 1, 1, ?), (3, 1, 'F3', 3, 3, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    // F1 と F2 のみ交戦中（F1 視点では単一戦争、F3 とは非交戦）
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 1) 無効な対象勢力 (自勢力ID=1 や 存在しない 999) -> strategy_faction_id = 0
    // 2) 非交戦勢力 F3 の invade -> strategy = 'default', strategy_faction_id = 0
    // 3) 交戦中 F1 が非交戦 F3 を invade 指定 -> strategy_faction_id = 0
    // 4) 単一戦争中 F1 が F2 を invade 指定 -> strategy_faction_id = 0 へ正規化
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_strategy, auto_paint_strategy_faction_id, created_at) VALUES \
         (1, 'u_self', 'h', 30, 1, 'defend', 1, ?), \
         (2, 'u_nowar', 'h', 30, 3, 'invade', 1, ?), \
         (3, 'u_nonwar_tgt', 'h', 30, 1, 'invade', 3, ?), \
         (4, 'u_single_war', 'h', 30, 1, 'invade', 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (3, 2, 0, ?), (1, 3, 0, ?), (1, 4, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query("UPDATE users SET auto_paint_versions = ?")
        .bind(r#"{"version":5,"strategy":4,"strategy_faction_id":3,"pct":2,"membership_reset":true}"#)
        .execute(&pool).await.unwrap();

    let _ = reconcile_board_and_db_on_startup(
        &pool,
        1,
        &mut board,
        &crate::state::ApConfig::default(),
    )
    .await
    .unwrap();

    let rows: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT id, auto_paint_strategy, auto_paint_strategy_faction_id FROM users ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows[0], (1, "defend".to_string(), 0));
    assert_eq!(rows[1], (2, "default".to_string(), 0));
    assert_eq!(rows[2], (3, "invade".to_string(), 0));
    assert_eq!(rows[3], (4, "invade".to_string(), 0));

    for repeat in [false, true] {
        if repeat {
            reconcile_board_and_db_on_startup(&pool, 1, &mut board, &crate::state::ApConfig::default())
                .await.unwrap();
        }
        let versions: Vec<sqlx::types::Json<crate::state::AutoPaintVersionTracker>> =
            sqlx::query_scalar("SELECT auto_paint_versions FROM users ORDER BY id")
                .fetch_all(&pool).await.unwrap();
        for (index, tracker) in versions.iter().enumerate() {
            assert_eq!(tracker.version, 6);
            assert_eq!(tracker.strategy, if index == 1 { 6 } else { 4 });
            assert_eq!(tracker.strategy_faction_id, 6);
            assert_eq!(tracker.pct, 2);
            assert!(tracker.membership_reset);
        }
    }
}

#[tokio::test]
async fn reconcile_repairs_zero_leader_with_members_and_orphan_action_notifications() {
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].set_core(true);
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, created_at) VALUES (1, 1, 'ZeroLeader', 2, 0, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (10, 'vice_u', 'h', 30, 1, ?), (11, 'plain_u', 'h', 30, 1, ?), (12, 'non_mgr', 'h', 30, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 10, 1, ?), (1, 11, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 孤立申請通知・孤立停戦通知・権限喪失通知（無所属ユーザー12）を投入
    sqlx::query(
        "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, is_read, created_at) VALUES \
         (1, 10, 'join_request', '参加申請', 'msg', 'join_request', 999, 0, ?), \
         (1, 10, 'ceasefire', '停戦提案', 'msg', 'ceasefire_offer', 88, 0, ?), \
         (1, 12, 'cession', '割譲提案', 'msg', 'cession_offer', 77, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &crate::state::ApConfig::default())
        .await
        .unwrap();

    let new_leader: i64 = sqlx::query_scalar("SELECT leader_user_id FROM factions WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(new_leader, 10, "leader_user_id=0 かつメンバーあり勢力は副主へ移譲されるべきです");

    let remaining_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND is_read = 0 AND action_kind IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_unread, 0, "孤立・権限喪失した未読要対応通知は既読化されるべきです");
}

#[tokio::test]
async fn reconcile_board_and_db_on_startup_purges_stale_and_ghost_cell_encirclement() {
    use crate::board::CellEncirclement;

    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    let size = 50usize;
    let params = MapGenParams {
        width: size,
        height: size,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut terrain = vec![1u8; size * size];
    terrain[0] = 0; // (0, 0) は海
    let mut board = Board::from_terrain(size, size, &terrain);

    // 有効勢力 1 とリーダーを作成
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'enc_rec_u1', 'h', 30, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'ValidF', 1, 1, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // (1,1): 勢力1 中核、(2,1): 勢力1 非中核、(3,1): DB未登録の幽霊勢力99
    let core_idx = board.idx(1, 1);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);

    let valid_idx = board.idx(2, 1);
    board.cells[valid_idx].faction_id = 1;
    board.cells[valid_idx].layers = 1;

    let ghost_idx = board.idx(3, 1);
    board.cells[ghost_idx].faction_id = 99;
    board.cells[ghost_idx].layers = 1;

    let sea_idx = board.idx(0, 0);
    let empty_idx = board.idx(4, 1);
    let db_only_idx = board.idx(5, 1);

    // 盤面チャンクを DB に保存
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    // メモリ・DB の双方に有効1件 + 不整合5種を投入
    board.cell_encirclement.insert(
        valid_idx,
        CellEncirclement {
            owner_faction_id: 1,
            ticks: 2,
        },
    );
    board.cell_encirclement.insert(
        core_idx,
        CellEncirclement {
            owner_faction_id: 1,
            ticks: 1,
        },
    );
    board.cell_encirclement.insert(
        ghost_idx,
        CellEncirclement {
            owner_faction_id: 99,
            ticks: 3,
        },
    );
    board.cell_encirclement.insert(
        sea_idx,
        CellEncirclement {
            owner_faction_id: 1,
            ticks: 1,
        },
    );
    board.cell_encirclement.insert(
        empty_idx,
        CellEncirclement {
            owner_faction_id: 1,
            ticks: 2,
        },
    );
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        let mut db_seed = board.cell_encirclement.clone();
        db_seed.insert(
            db_only_idx,
            CellEncirclement {
                owner_faction_id: 1,
                ticks: 4,
            },
        );
        replace_encirclement_in_tx(&mut tx, 1, &db_seed)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let ap_cfg = crate::state::ApConfig::default();
    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
        .await
        .unwrap();

    // メモリ側: 有効な非中核 (2,1) のみ残存
    assert_eq!(board.cell_encirclement.len(), 1);
    assert_eq!(
        board.cell_encirclement.get(&valid_idx),
        Some(&CellEncirclement {
            owner_faction_id: 1,
            ticks: 2,
        })
    );
    // DB側も同様に有効1件のみ残存
    let db_rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT cell_idx, owner_faction_id, ticks FROM cell_encirclement WHERE season_id = 1 ORDER BY cell_idx",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(db_rows, vec![(valid_idx as i64, 1, 2)]);
}

#[tokio::test]
async fn reconcile_rejects_out_of_range_active_faction_ids_before_repair() {
    let ap_cfg = crate::state::ApConfig::default();
    let size = crate::board::CHUNK_SIZE;
    for bad_id in [0_i64, -1, i64::from(u16::MAX), i64::from(u16::MAX) + 1] {
        let pool = init_memory_db().await.unwrap();
        let mut board = crate::board::Board::from_terrain(size, size, &vec![1u8; size * size]);
        let params = crate::map_gen::MapGenParams {
            width: size,
            height: size,
            land_ratio_pct: 100,
            continent_ratio_pct: 80,
            max_island_count: None,
            max_lake_count: None,
            max_lake_area_pct: 5,
            seed: 1,
        };
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();

        let now = now_rfc3339();
        sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, 'Bad', 1, 1, ?)")
            .bind(bad_id)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        // 自動修復が走っていればリセットされる不整合ユーザーを用意する
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 50, 999, ?)")
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();

        let err = reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
            .await
            .unwrap_err();
        assert!(err.contains("有効範囲外"), "bad_id={bad_id}: {err}");

        // 自動修復による書き込みが一切行われていないこと
        let user_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(user_fid, 999, "bad_id={bad_id}: 自動修復前に停止すべきです");
    }
}

#[tokio::test]
async fn reconcile_still_repairs_orphan_cell_with_sea_sentinel_faction_id() {
    let pool = init_memory_db().await.unwrap();
    let size = crate::board::CHUNK_SIZE;
    let mut board = crate::board::Board::from_terrain(size, size, &vec![1u8; size * size]);
    let idx = board.idx(1, 1);
    board.cells[idx].faction_id = u16::MAX;
    board.cells[idx].color_id = 5;
    board.cells[idx].layers = 1;
    let params = crate::map_gen::MapGenParams {
        width: size,
        height: size,
        land_ratio_pct: 100,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    tx.commit().await.unwrap();

    let ap_cfg = crate::state::ApConfig::default();
    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
        .await
        .unwrap();
    assert_eq!(board.cells[idx].faction_id, 0);
    assert_eq!(board.cells[idx].color_id, 0);
    assert_eq!(board.cells[idx].layers, 0);
}

#[tokio::test]
async fn point_request_notifications_and_orphan_proposals_are_cleaned_on_role_loss_dissolve_and_reconcile() {
    let pool = init_memory_db().await.unwrap();
    let size = crate::board::CHUNK_SIZE;
    let mut board = crate::board::Board::from_terrain(size, size, &vec![1u8; size * size]);
    let params = crate::map_gen::MapGenParams {
        width: size,
        height: size,
        land_ratio_pct: 100,
        continent_ratio_pct: 80,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 1,
    };
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    let now = now_rfc3339();
    for (uid, name, fid) in [
        (1i64, "u1", 1i64),
        (2, "u2", 2),
        (3, "u3", 2),
        (4, "u4", 3),
    ] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)")
            .bind(uid)
            .bind(name)
            .bind(fid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (fid, name, leader) in [(1i64, "F1", 1i64), (2, "F2", 2), (3, "F3", 4)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, 1, 1, 0, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(leader)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    for (fid, uid, vice) in [(1i64, 1i64, 0i64), (2, 2, 0), (2, 3, 1), (3, 4, 0)] {
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (?, ?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(vice)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }

    // 1) F1 -> F2 のポイント要求（from=2, to=1）と F3 -> F2 のポイント要求（from=2, to=3）、さらに孤立要求（from=2, to=999）
    sqlx::query(
        "INSERT INTO point_transfer_proposals (season_id, from_faction_id, to_faction_id, amount, proposed_by, created_at)
         VALUES (1, 2, 1, 100, 1, ?), (1, 2, 3, 200, 4, ?), (1, 2, 999, 300, 99, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // u2(主)・u3(副主) にそれぞれ point_request 通知を登録
    for (uid, target_fid) in [(2i64, 1i64), (3, 1), (2, 3), (2, 999)] {
        sqlx::query(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, is_read, created_at)
             VALUES (1, ?, 'diplomacy', 'ポイント要求', 'msg', 'point_request', ?, 0, ?)",
        )
        .bind(uid)
        .bind(target_fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }

    // 2) u3 が権限喪失（mark_user_action_notifications_read_in_tx）→ u3 の point_request が既読化されること
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        let read_cnt = crate::db::mark_user_action_notifications_read_in_tx(&mut tx, 1, 3)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(read_cnt, 1);
    }

    // 3) 要求元 F3 が解散（dissolve_faction_in_tx_at_tick）→ 相手勢力主 u2 宛ての F3 要求通知が既読化されること
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::dissolve_faction_in_tx_at_tick(&mut tx, 1, 3, 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let f3_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 2 AND action_kind = 'point_request' AND action_target_id = 3 AND is_read = 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(f3_unread, 0, "解散した要求元勢力の point_request 通知は既読化されるべき");

    // 生存する二勢力の領土を復元し、存在するが領土を失った勢力も同時に検査する。
    for fid in 1..=2 {
        board.cells[fid].faction_id = fid as u16;
        board.cells[fid].layers = 1;
        board.cells[fid].set_core(true);
    }
    sqlx::query("UPDATE users SET faction_id=4 WHERE id=4").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO factions (id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
        VALUES (4,1,'F4',4,4,1,1,0,1,?)").bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(4,4,?)").bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO point_transfer_proposals(season_id,from_faction_id,to_faction_id,amount,proposed_by,created_at)
        VALUES(1,2,4,10,4,?)").bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO user_notifications(season_id,user_id,kind,title,message,action_kind,action_target_id,is_read,created_at)
        VALUES(1,2,'diplomacy','ポイント要求','msg','point_request',4,0,?)").bind(&now).execute(&pool).await.unwrap();

    sqlx::query("UPDATE factions SET points=300 WHERE id=2").execute(&pool).await.unwrap();
    // 4) reconcile 実行 → 孤立要求 (to=999) が削除され、対応通知も既読化され、有効な F1->F2 通知は未読維持されること
    let ap_cfg = crate::state::ApConfig::default();
    reconcile_board_and_db_on_startup(&pool, 1, &mut board, &ap_cfg)
        .await
        .unwrap();

    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT is_extinct FROM factions WHERE id=4").fetch_one(&pool).await.unwrap(), 1);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM point_transfer_proposals WHERE to_faction_id=4").fetch_one(&pool).await.unwrap(), 0);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT is_read FROM user_notifications WHERE action_target_id=4 AND action_kind='point_request'").fetch_one(&pool).await.unwrap(), 1);
    let orphan_props: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM point_transfer_proposals WHERE season_id = 1 AND to_faction_id = 999",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(orphan_props, 0, "孤立 point_transfer_proposals は削除されるべき");

    let orphan_notif_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 2 AND action_kind = 'point_request' AND action_target_id = 999 AND is_read = 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(orphan_notif_unread, 0, "孤立 point_request 通知は reconcile で既読化されるべき");

    let valid_notif_unread: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE user_id = 2 AND action_kind = 'point_request' AND action_target_id = 1 AND is_read = 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(valid_notif_unread, 1, "有効な point_request 通知は未読のまま維持されるべき");
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT points FROM factions WHERE id=2").fetch_one(&pool).await.unwrap(), 300);
}

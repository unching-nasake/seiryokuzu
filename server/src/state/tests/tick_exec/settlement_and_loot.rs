use super::*;

#[tokio::test]
async fn protectorate_ap_tribute_splits_30pct_equally_across_suzerain_members_and_clamps_max_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (fid, x) in [(1u16, 10usize), (2, 20), (3, 30), (4, 40)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 100;
        ap_cfg.refill_max = 100;
        ap_cfg.max_ap = 250;
    }
    {
        let mut rules = state.game_rules.write();
        rules.protectorate_point_tribute_pct = 30;
    }
    let now = crate::db::now_rfc3339();

    // 勢力1(宗主国: メンバー2人 u1, u2), 勢力2(保護国A: メンバー2人 u3, u4),
    // 勢力3(保護国B: メンバー1人 u5), 勢力4(第三国: メンバー1人 u6), 無所属 u7
    for (uid, name, fid, start_ap) in [
        (1, "suz_1", 1, 100),
        (2, "suz_2", 1, 230), // max_ap=250 クランプ検証用
        (3, "protA_1", 2, 0),
        (4, "protA_2", 2, 0),
        (5, "protB_1", 3, 0),
        (6, "third_1", 4, 0),
        (7, "solo_1", 0, 0),
    ] {
        sqlx::query(
            "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(?,?,'x',?,?,?)",
        )
        .bind(uid)
        .bind(name)
        .bind(start_ap)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (fid, name, leader) in [(1, "宗主", 1), (2, "保護A", 3), (3, "保護B", 5), (4, "第三", 6)] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,created_at)
             VALUES(?,1,?,?,?,1,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(leader)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (fid, uid) in [(1, 1), (1, 2), (2, 3), (2, 4), (3, 5), (4, 6)] {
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
    sqlx::query(
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
         VALUES(1,1,2,?),(1,1,3,?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO protectorate_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,4,2)")
        .execute(&state.pool)
        .await
        .unwrap();

    // AP上納は新仕様で廃止されたため、全メンバー通常補充 (100 AP) のままとなる
    state.execute_hourly_tick(true).await.unwrap();

    let aps: Vec<(i64, i64)> = sqlx::query_as("SELECT id, ap FROM users ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        aps,
        vec![
            (1, 200),
            (2, 250),
            (3, 100),
            (4, 100),
            (5, 100),
            (6, 100),
            (7, 100),
        ]
    );

    // protectorate_cooldowns も 2 -> 1 へ減算される
    let rem_cd: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM protectorate_cooldowns WHERE season_id=1 AND faction_id=4",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(rem_cd, 1);
}

#[tokio::test]
async fn auto_paint_filtered_empty_preserves_cell_development() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let core_idx = board.idx(10, 10);
    board.cells[core_idx].faction_id = 1;
    board.cells[core_idx].color_id = 1;
    board.cells[core_idx].layers = 1;
    board.cells[core_idx].set_core(true);
    board.cell_development[core_idx] = 4;
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 10;
        ap_cfg.refill_max = 10;
        ap_cfg.max_ap = 1000;
    }
    let now = crate::db::now_rfc3339();
    // 自動塗り有効だが reserve_ap=100 で補充後 AP (60) <= reserve_ap となり実行対象から全件除外されるケース
    sqlx::query(
        "INSERT INTO users(id,username,password_hash,ap,faction_id,auto_paint_enabled,auto_paint_ap_mode,auto_paint_reserve_ap,created_at)
         VALUES(1,'reserve_user','x',50,1,1,'reserve',100,?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,allow_auto_paint,is_extinct,created_at)
         VALUES(1,1,'F1',1,1,1,1,1,0,?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members(faction_id,user_id,is_vice_leader,joined_at) VALUES(1,1,0,?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    assert_eq!(state.board.read().cell_development[core_idx], 4);
}

#[tokio::test]
async fn execute_tick_non_allied_protectorate_support_invade_succeeds_for_targeted_and_all() {
    async fn run_case(mode: &str) {
        let pool = init_memory_db().await.unwrap();
        let params = MapGenParams::default_with_seed(1);
        let terrain = vec![1u8; 50 * 50];
        let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

        // 宗主国(1): 敵(3)から離れた位置
        let f1_core = board.idx(2, 2);
        board.cells[f1_core].faction_id = 1;
        board.cells[f1_core].color_id = 1;
        board.cells[f1_core].layers = 1;
        board.cells[f1_core].set_core(true);

        // 保護国(2): 敵(3)と隣接
        let f2_core = board.idx(10, 10);
        board.cells[f2_core].faction_id = 2;
        board.cells[f2_core].color_id = 5;
        board.cells[f2_core].layers = 1;
        board.cells[f2_core].set_core(true);

        // 敵(3): 保護国(2)の隣に通常マス+別位置中核
        let f3_target = board.idx(11, 10);
        board.cells[f3_target].faction_id = 3;
        board.cells[f3_target].color_id = 3;
        board.cells[f3_target].layers = 1;
        let f3_core = board.idx(12, 10);
        board.cells[f3_core].faction_id = 3;
        board.cells[f3_core].color_id = 3;
        board.cells[f3_core].layers = 1;
        board.cells[f3_core].set_core(true);

        {
            let mut tx = begin_immediate(&pool).await.unwrap();
            crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        let now = Utc::now().to_rfc3339();
        for (fid, name, color, used, terr, core, uid, uname) in [
            (1i64, "宗主", 1i64, 1i64, 1i64, 1i64, 1i64, "u1"),
            (2i64, "保護", 5i64, 2i64, 1i64, 1i64, 2i64, "u2"),
            (3i64, "敵国", 3i64, 1i64, 2i64, 1i64, 3i64, "u3"),
        ] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, initial_core_used, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, allow_auto_paint, created_at)
                 VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, 1, ?)",
            )
            .bind(fid)
            .bind(name)
            .bind(color)
            .bind(used)
            .bind(uid)
            .bind(terr)
            .bind(core)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
            )
            .bind(uid)
            .bind(uname)
            .bind(fid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
                .bind(fid)
                .bind(uid)
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
        }

        // 宗主国(1)のユーザーだけ自動塗り(invade)を有効化し、同盟支援ONのまま実行する
        let targets_json = if mode == "targeted" {
            r#"{"cells":[{"x":11,"y":10}],"alliance_support":true}"#
        } else {
            r#"{"alliance_support":true}"#
        };
        sqlx::query(
            "UPDATE users
             SET auto_paint_enabled = 1,
                 auto_paint_reserve_ap = 0,
                 auto_paint_ap_mode = 'reserve',
                 auto_paint_mode = ?,
                 auto_paint_targets = ?,
                 auto_paint_strategy = 'invade',
                 auto_paint_strategy_faction_id = 3
             WHERE id = 1",
        )
        .bind(mode)
        .bind(targets_json)
        .execute(&pool)
        .await
        .unwrap();

        // 非同盟の保護関係を作成
        sqlx::query(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 1, 2, ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

        // 正規防衛戦: 敵(3)が保護国(2)へ宣戦し、宗主国(1)が保護関係で自動防衛参戦
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::wars::declare_at_tick(&mut tx, 1, 3, 2, &now, 1)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let state = AppState::new(test_config(), pool, board, params, 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state.game_rules.write().initial_core_quota = 3;
        {
            let mut ap_cfg = state.ap_config.write();
            ap_cfg.refill_min = 0;
            ap_cfg.refill_max = 0;
            ap_cfg.max_ap = 100;
        }

        let u1_ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let u2_ap_before: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let f2_used_before: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
                .fetch_one(&state.pool)
                .await
                .unwrap();

        state.execute_hourly_tick(true).await.unwrap();

        let (owner, color) = {
            let b = state.board.read();
            let c = b.cells[f3_target];
            (c.faction_id, c.color_id)
        };
        assert_eq!(owner, 2, "mode={mode}: 奪取マスは受益国(保護国2)に帰属すること");
        assert_eq!(color, 5, "mode={mode}: 奪取マスは受益国(保護国2)の色ID=5になること");

        let u1_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let u2_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let f2_used_after: i64 =
            sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
                .fetch_one(&state.pool)
                .await
                .unwrap();

        assert!(u1_ap_after < u1_ap_before, "mode={mode}: 実行者(宗主国1)のみAPを消費すること");
        assert!(u2_ap_after >= u2_ap_before, "mode={mode}: 受益国(保護国2)のAPは消費されないこと");
        assert_eq!(f2_used_after, f2_used_before, "mode={mode}: 敵領奪取では受益国の初期中核枠は不正にリセット/消費されないこと");
    }

    run_case("targeted").await;
    run_case("all").await;
}

#[tokio::test]
async fn execute_tick_non_allied_protectorate_support_uses_beneficiary_initial_core_quota() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let terrain = vec![1u8; 50 * 50];
    let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

    // 宗主国(1): 敵(3)から離れた位置
    let f1_core = board.idx(2, 2);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    // 保護国(2): 中核(10,10) + 旧中核履歴を持つ非中核の昇格候補2マス(11,9), (11,11)
    let f2_core = board.idx(10, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 5;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let promo_a = board.idx(11, 9);
    let promo_b = board.idx(11, 11);
    for idx in [promo_a, promo_b] {
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = 1;
        board.cells[idx].old_core_faction = 2;
        board.cells[idx].set_old_core_ttl(5);
    }

    // 敵(3): (11,10) は保護国(2)の旧中核（奪還で連結昇格が発火する）
    let f3_target = board.idx(11, 10);
    board.cells[f3_target].faction_id = 3;
    board.cells[f3_target].color_id = 3;
    board.cells[f3_target].layers = 1;
    board.cells[f3_target].old_core_faction = 2;
    board.cells[f3_target].set_old_core_ttl(5);
    let f3_core = board.idx(12, 10);
    board.cells[f3_core].faction_id = 3;
    board.cells[f3_core].color_id = 3;
    board.cells[f3_core].layers = 1;
    board.cells[f3_core].set_core(true);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    // 受益国(2)は initial_core_used = 2（上限3のため残枠1）
    for (fid, name, color, used, terr, core, uid, uname) in [
        (1i64, "宗主", 1i64, 1i64, 1i64, 1i64, 1i64, "u1"),
        (2i64, "保護", 5i64, 2i64, 3i64, 1i64, 2i64, "u2"),
        (3i64, "敵国", 3i64, 1i64, 2i64, 1i64, 3i64, "u3"),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, initial_core_used, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, allow_auto_paint, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 0, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(used)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 50, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }

    sqlx::query(
        "UPDATE users
         SET auto_paint_enabled = 1,
             auto_paint_reserve_ap = 0,
             auto_paint_ap_mode = 'reserve',
             auto_paint_mode = 'targeted',
             auto_paint_targets = '{\"cells\":[{\"x\":11,\"y\":10}],\"alliance_support\":true}',
             auto_paint_strategy = 'invade',
             auto_paint_strategy_faction_id = 3
         WHERE id = 1",
    )
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = begin_immediate(&pool).await.unwrap();
    crate::db::wars::declare_at_tick(&mut tx, 1, 3, 2, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().initial_core_quota = 3;
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 0;
        ap_cfg.refill_max = 0;
        ap_cfg.max_ap = 100;
    }

    state.execute_hourly_tick(true).await.unwrap();

    let (target_owner, target_color, target_is_core, promoted_count) = {
        let b = state.board.read();
        let c = b.cells[f3_target];
        let promoted = [promo_a, promo_b]
            .into_iter()
            .filter(|&idx| b.cells[idx].is_core())
            .count();
        (c.faction_id, c.color_id, c.is_core(), promoted)
    };
    assert_eq!(target_owner, 2);
    assert_eq!(target_color, 5);
    assert!(target_is_core, "受益国の旧中核奪還で中核として復活すること");
    assert_eq!(promoted_count, 1, "受益国の残枠1の分だけ連結昇格すること");

    let f1_used_after: i64 = sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let f2_used_after: i64 = sqlx::query_scalar("SELECT initial_core_used FROM factions WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u1_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u2_ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(f1_used_after, 1, "実行者の中核枠は変化しないこと");
    assert_eq!(f2_used_after, 3, "受益国の中核枠が2→3に消費されること");
    assert!(u1_ap_after < 50, "実行者のみAPを消費すること");
    assert_eq!(u2_ap_after, 50, "受益国のAPは消費されないこと");
}

#[tokio::test]
async fn execute_tick_skips_protectorate_tribute_when_suzerain_already_extinct_from_reconcile() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let terrain = vec![1u8; 50 * 50];
    let mut board = crate::board::Board::from_terrain(50, 50, &terrain);

    // 保護国(2)のみ生存（中核あり）。宗主国(1)は復旧で既に is_extinct=1 済み（盤面領土0）。
    let f2_core = board.idx(10, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name, terr, core, extinct, uid, uname) in [
        (1i64, "滅亡済み宗主", 0i64, 0i64, 1i64, 1i64, "u1"),
        (2i64, "生存保護国", 1i64, 1i64, 0i64, 2i64, "u2"),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(uid)
        .bind(terr)
        .bind(core)
        .bind(extinct)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().protectorate_point_tribute_pct = 50;
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 10;
        ap_cfg.refill_max = 10;
        ap_cfg.max_ap = 100;
    }

    state.execute_hourly_tick(true).await.unwrap();

    let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let u2_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u1_ap, 20, "滅亡確定済み宗主国にも通常補充分(10)が入り上納分は加算されないこと");
    assert_eq!(u2_ap, 20, "生存保護国にも通常補充分(10)がそのまま入り上納されないこと");
}

#[tokio::test]
async fn execute_tick_adds_faction_points_syncs_income_decrements_cd_and_halves_encircled_dev() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        width: 50,
        height: 50,
        land_ratio_pct: 100,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();
    // 勢力1: 中核 (5,5) 開発度 2 -> (1+2)*3 = 9、通常 (6,5) 開発度 4 -> 5
    // 包囲用の壁 (19..=21, 19..=21) のうち8マス -> 各 1 = 8
    // 合計 9 + 5 + 8 = 22 / Tick
    let c1 = board.idx(5, 5);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(5, 5, 2);

    let n1 = board.idx(6, 5);
    board.cells[n1].faction_id = 1;
    board.cells[n1].color_id = 1;
    board.cells[n1].layers = 1;
    board.set_development_in_place(6, 5, 4);

    for y in 19..=21 {
        for x in 19..=21 {
            if x == 20 && y == 20 {
                continue;
            }
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
        }
    }

    // 勢力2: 本拠中核 (40,40) 開発度 0 -> 3、孤立非中核 (20,20) 開発度 11 -> 12
    let c2 = board.idx(40, 40);
    board.cells[c2].faction_id = 2;
    board.cells[c2].color_id = 2;
    board.cells[c2].layers = 1;
    board.cells[c2].set_core(true);

    let iso = board.idx(20, 20);
    board.cells[iso].faction_id = 2;
    board.cells[iso].color_id = 2;
    board.cells[iso].layers = 1;
    board.set_development_in_place(20, 20, 11);

    for (fid, name, color, terr, core, cd) in [
        (1i64, "勢力A", 1i64, 10i64, 1i64, 3i64),
        (2i64, "勢力B", 2i64, 2i64, 1i64, 0i64),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, ap_grant_cooldown_ticks, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 1, ?, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(cd)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 1;

    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    state.execute_manual_tick().await.unwrap();

    // 包囲陥落により (20,20) は勢力1へ移り、開発度 11 -> 1 (リセット)
    assert_eq!(state.board.read().cells[iso].faction_id, 1);
    assert_eq!(state.board.read().development_at(20, 20), 1);

    // 産出量: 勢力1 = 中核(2,2) dev=1 -> 10、勢力2 = 中核(40,40) dev=1 -> 10（現段階ではまだ毎Tick加算）
    let (p1, cd1): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let (p2, cd2): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cd1, 2);
    assert_eq!(cd2, 0);
    assert!(p1 >= 0 && p2 >= 0);

    // GET /api/board/development で gzip 開発度スナップショットが取得できること
    let addr: std::net::SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let resp = crate::api::board_development_snapshot(
        axum::extract::ConnectInfo(addr),
        axum::extract::State(std::sync::Arc::new(state)),
        axum::http::HeaderMap::new(),
    )
    .await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let mut decoder = flate2::read::GzDecoder::new(&body[..]);
    let mut raw = Vec::new();
    std::io::Read::read_to_end(&mut decoder, &mut raw).unwrap();
    assert_eq!(raw.len(), 50 * 50);
    assert_eq!(raw[5 * 50 + 5], 2);
    assert_eq!(raw[20 * 50 + 20], 1);
}

#[tokio::test]
async fn tick_stats_balance_and_notification_with_and_without_auto_paint() {
    for auto in [false, true] {
        for settled in [false, true] {
            let pool = init_memory_db().await.unwrap();
            let mut board = Board::from_terrain(50, 50, &vec![1; 2500]);
            let idx = board.idx(10, 10);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cells[idx].layers = 1;
            board.cells[idx].set_core(true);
            board.set_development_in_place(10, 10, 1);
            let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
            *state.phase_override.write() = Some(SeasonPhase::Active);
            {
                let mut rules = state.game_rules.write();
                rules.point_settlement_interval_ticks = if settled { 1 } else { 2 };
                rules.dev1_core_point_income = 17;
            }
            let now = now_rfc3339();
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count,
                  core_count, points, allow_auto_paint, initial_core_used, created_at)
                 VALUES (1, 1, 'F1', 1, 1, 1, 1, 100, 1, 100, ?)",
            )
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                  auto_paint_reserve_ap, auto_paint_mode, auto_paint_targets, created_at)
                 VALUES (1, 'player', 'h', 10, 1, ?, 0, 'targeted', ?, ?)",
            )
            .bind(auto)
            .bind(serde_json::json!({"cells":[{"x":11,"y":10}]}).to_string())
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
                .bind(&now)
                .execute(&state.pool)
                .await
                .unwrap();
            let mut rx = state.broadcast_tx.subscribe();
            state.execute_hourly_tick(true).await.unwrap();
            let result: (i64, i64, i64) = sqlx::query_as(
                "SELECT territory_count, core_count, points FROM factions WHERE id = 1",
            )
            .fetch_one(&state.pool)
            .await
            .unwrap();
            // 決算は自動塗り前の中核1個を対象とし、統計は取得後の領土を含む。
            assert_eq!(result, (1 + i64::from(auto), 1, if settled { 117 } else { 100 }));
            let mut events = Vec::new();
            while let Ok(frame) = rx.try_recv() {
                if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                    let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                    if event["type"] == "hourly_tick" {
                        events.push(event);
                    }
                }
            }
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["settled"], settled);
            assert_eq!(events[0]["point_settlement_elapsed_ticks"], u8::from(!settled));
            assert_eq!(events[0]["next_point_settlement_in_ticks"], 1);
        }
    }
}

#[tokio::test]
async fn settlement_runs_every_10_ticks_with_step1_core_expiring_old_core_and_excludes_auto_paint() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1: 本拠中核 (10,10) dev=1 (+10)
    //        (11,10) 自然中核化まであと1Tick (tick=9, 10Tick目で昇格 -> 今回から+10)
    //        (12,10) 戦争相手2の旧中核 (old_core_ttl=1 -> 10Tick目の決算では2倍維持費=2、その後Step3でTTL失効)
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(10, 10, 1);

    let promoting = board.idx(11, 10);
    board.cells[promoting].faction_id = 1;
    board.cells[promoting].color_id = 1;
    board.cells[promoting].layers = 1;
    board.cells[promoting].set_assimilation_ticks(9);
    board.set_development_in_place(11, 10, 1);

    let expiring = board.idx(12, 10);
    board.cells[expiring].faction_id = 1;
    board.cells[expiring].color_id = 1;
    board.cells[expiring].layers = 1;
    board.cells[expiring].old_core_faction = 2;
    board.cells[expiring].set_old_core_ttl(10); // Tick1..9で1減りTick10開始時に1
    board.set_development_in_place(12, 10, 1);

    // 勢力2: 離れた本拠中核 (40,40) dev=1
    let c2 = board.idx(40, 40);
    board.cells[c2].faction_id = 2;
    board.cells[c2].color_id = 2;
    board.cells[c2].layers = 1;
    board.cells[c2].set_core(true);
    board.set_development_in_place(40, 40, 1);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.assimilation_required_ticks = 19; // Tick1..9ではまだ昇格せず、Tick10で19に到達(9+10)
        r.point_settlement_interval_ticks = 10;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
        ap.max_ap = 100;
    }
    for (fid, name, terr, core) in [(1i64, "F1", 3i64, 1i64), (2i64, "F2", 1i64, 1i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 0, ?, ?)",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // Tick 1..9: 決算なし
    for t in 1..=9u16 {
        state.execute_hourly_tick(true).await.unwrap();
        assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), t);
        let pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(pts, 0, "Tick {t} では決算しないべき");
    }
    assert_eq!(state.board.read().cells[expiring].old_core_ttl(), 1);
    assert!(!state.board.read().cells[promoting].is_core());

    // Tick 10 だけ勢力1のユーザーに自動塗りを有効化し、Step5での拡張分が今回決算に含まれないことを確認する
    let auto_targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 13, "y": 10}]
    })
    .to_string();
    sqlx::query(
        "UPDATE users SET ap = 10, auto_paint_enabled = 1, auto_paint_reserve_ap = 0, auto_paint_mode = 'targeted', auto_paint_target_layers = 1, auto_paint_targets = ? WHERE id = 1",
    )
    .bind(&auto_targets)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut bcast_rx = state.broadcast_tx.subscribe();
    state.execute_hourly_tick(true).await.unwrap();

    // Tick 10 決算: 中核 (10,10)=+10, Step1昇格 (11,10)=+10, 失効直前敵旧中核 (12,10)=-2 => +18 (自動塗り(13,10)は除外)
    let pts10: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts10, 18);
    assert_eq!(state.board.read().cells[promoting].is_core(), true);
    assert_eq!(state.board.read().cells[expiring].old_core_ttl(), 0);
    assert_eq!(state.board.read().cells[expiring].old_core_faction, 0);
    let auto_idx = state.board.read().idx(13, 10);
    assert_eq!(state.board.read().cells[auto_idx].faction_id, 1);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);

    let mut saw_settled = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if v["type"] == "hourly_tick" {
                    assert_eq!(v["settled"], true);
                    assert_eq!(v["settlement_deltas"]["1"], pts10);
                    assert_eq!(v["next_point_settlement_in_ticks"], 10);
                    saw_settled = true;
                }
            }
        }
    }
    assert!(saw_settled);

    // Tick 11: 決算なし
    state.execute_hourly_tick(true).await.unwrap();
    let pts11: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts11, 18);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn deficit_halves_ap_refill_same_tick_for_players_and_auto_paint_and_recovers_on_surplus() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1: 中核1(dev=1 -> +10) + 占領地12(距離<=15 -> -12) => 純増減 -2
    let core = board.idx(10, 10);
    board.cells[core].faction_id = 1;
    board.cells[core].color_id = 1;
    board.cells[core].layers = 1;
    board.cells[core].set_core(true);
    board.set_development_in_place(10, 10, 1);
    for dx in 1..=12usize {
        let idx = board.idx(10 + dx, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.point_settlement_interval_ticks = 1;
        r.assimilation_required_ticks = 100;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 15;
        ap.refill_max = 15;
        ap.max_ap = 100;
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, created_at)
         VALUES (1, 1, 'Deficit', 1, 1, 13, 1, 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // u1: 自動塗りなし(補充APそのまま確認)、u2: 自動塗り100%(7APのみ使えることを確認)
    let auto_targets = serde_json::json!({
        "rects": [{ "x1": 10, "y1": 11, "x2": 21, "y2": 11 }],
        "cells": []
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 0, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (2, 'u2', 'h', 0, 1, 1, 0, 'targeted', 1, ?, ?)",
    )
    .bind(&auto_targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (1, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1Tick目: 残高 0 + 10 - 12 = -2 -> 同一Tickの補充 15 -> 7 (切り捨て)、自動塗りも最大7マス
    state.execute_hourly_tick(true).await.unwrap();
    let pts1: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts1, -2);
    let ap1: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let ap2: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1, 7, "赤字確定Tickから補充APは15->7に切り捨て半減するべき");
    assert_eq!(ap2, 0, "自動塗りも7AP全額を消費しているべき");
    let painted_row11 = (10..=21usize)
        .filter(|&x| state.board.read().cells[state.board.read().idx(x, 11)].faction_id == 1)
        .count();
    assert_eq!(painted_row11, 7, "自動塗りに使われた予算も半減後の7APであるべき");

    // 2Tick目: 残高を 20 へ戻して黒字着地すると同一Tickから通常補充 15 AP に復帰する
    sqlx::query("UPDATE factions SET points = 20 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 0, auto_paint_enabled = 0 WHERE id IN (1, 2)")
        .execute(&state.pool)
        .await
        .unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let ap1_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap1_after, 15, "残高が0以上に復帰したTickから通常補充15APに戻るべき");
}

#[tokio::test]
async fn protectorate_settlement_transfers_50pct_positive_net_profit_only_and_logs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 宗主国1: 中核(5,5) dev=1 (+10)
    let c1 = board.idx(5, 5);
    board.cells[c1].faction_id = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(5, 5, 1);

    // 保護国2(黒字奇数): 中核(15,15) dev=4 (+100) + (16,15) dev=1 (+10) - 占領地9マス (-9) => 純利益 101 -> 宗主50 / 保護51
    let c2a = board.idx(15, 15);
    board.cells[c2a].faction_id = 2;
    board.cells[c2a].set_core(true);
    board.set_development_in_place(15, 15, 4);
    let c2b = board.idx(16, 15);
    board.cells[c2b].faction_id = 2;
    board.cells[c2b].set_core(true);
    board.set_development_in_place(16, 15, 1);
    for dx in 1..=9usize {
        let idx = board.idx(16 + dx, 15);
        board.cells[idx].faction_id = 2;
    }

    // 保護国3(赤字): 中核(30,30) dev=1 (+10) - 占領地11マス (-11) => 純利益 -1 -> 移転なし
    let c3 = board.idx(30, 30);
    board.cells[c3].faction_id = 3;
    board.cells[c3].set_core(true);
    board.set_development_in_place(30, 30, 1);
    for dx in 1..=11usize {
        let idx = board.idx(30 + dx, 30);
        board.cells[idx].faction_id = 3;
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.point_settlement_interval_ticks = 1;
        r.protectorate_point_tribute_pct = 50;
        r.assimilation_required_ticks = 100;
        r.supply_cut_abandon_ticks = 0;
        r.encirclement_capture_ticks = 0;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 20;
        ap.refill_max = 20;
        ap.max_ap = 100;
    }
    for (fid, name, terr, core) in [(1i64, "宗主", 1i64, 1i64), (2, "保護黒字", 11, 2), (3, "保護赤字", 12, 1)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 0, ?, ?)")
            .bind(fid)
            .bind(format!("p{fid}"))
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(fid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, ?), (1, 1, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();

    let pts: Vec<(i64, i64)> = sqlx::query_as("SELECT id, points FROM factions ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts, vec![(1, 60), (2, 51), (3, -1)]);

    let aps: Vec<(i64, i64)> = sqlx::query_as("SELECT id, ap FROM users ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(aps, vec![(1, 20), (2, 20), (3, 10)], "AP上納なし・赤字保護国3のみ半減");

    let transfer_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%保護国決算：%50%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(transfer_logs, 1);
}

#[tokio::test]
async fn final_tick_settlement_runs_once_only_for_executed_slots() {
    for (manual, expired, elapsed, expected) in [
        (false, false, 9u16, 0u16),
        (true, false, 9, 0),
        (false, false, 8, 9),
        (false, true, 9, 9),
    ] {
        let pool = init_memory_db().await.unwrap();
        let mut board = Board::from_terrain(100, 100, &[1; 10000]);
        let idx = board.idx(10, 10);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.set_development_in_place(10, 10, 1);
        let state = AppState::new(test_config(), pool.clone(), board, MapGenParams::default_with_seed(1), 1);
        {
            let mut rules = state.game_rules.write();
            rules.tick_interval_minutes = 60;
            rules.point_settlement_interval_ticks = 10;
            rules.dev1_core_point_income = 100;
            rules.max_ticks = if manual || expired {
                1
            } else {
                crate::season::SeasonSchedule::from_rules(*rules).max_ticks(1)
            };
        }
        let schedule = state.current_schedule();
        let start = crate::season::cycle_start_utc(1, schedule);
        let end = crate::season::cycle_end_utc(1, schedule);
        sqlx::query("INSERT INTO factions (id,season_id,name,color_id,leader_user_id,territory_count,core_count,points,created_at)
                     VALUES (1,1,'f',1,1,1,1,0,?)")
            .bind(start.to_rfc3339()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO users (id,username,password_hash,ap,faction_id,created_at) VALUES (1,'u','x',7,1,?)")
            .bind(start.to_rfc3339()).execute(&pool).await.unwrap();
        let key = "point_settlement_elapsed_ticks";
        crate::db::save_setting(&pool, key, &elapsed.to_string()).await.unwrap();
        state.point_settlement_elapsed_ticks.store(elapsed, Ordering::Release);
        let mut rx = state.broadcast_tx.subscribe();
        assert!(state.execute_scheduled_tick(false, start.timestamp() / 60, None, start)
            .await.unwrap().is_none());
        assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), elapsed);
        if expired {
            let now = start + chrono::Duration::minutes(71);
            assert!(state.finalize_expired_custom_limit_auto_freeze_with_clock(None, || now)
                .await.unwrap());
        } else if manual {
            let now = start + chrono::Duration::minutes(30);
            let run = || state.execute_manual_tick_with_clock_and_op_id(|| now, Some("final".into()));
            let tick = run().await.unwrap();
            assert_eq!(tick.tick_number, 1);
            assert_eq!(run().await.unwrap(), tick);
        } else {
            let run = || state.execute_scheduled_tick(true, end.timestamp() / 60, None, end);
            assert!(run().await.unwrap().is_some());
            assert!(run().await.unwrap().is_none());
        }
        let settled = expected == 0;
        assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), expected);
        assert_eq!(crate::db::load_setting(&pool, key).await, Some(expected.to_string()));
        let points: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(points, if settled { 100 } else { 0 });
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(ap, 7);
        let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%ポイント決算実施%'")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(logs, i64::from(settled));
        let mut events = 0;
        while let Ok(frame) = rx.try_recv() {
            let Ok(event) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) else { continue };
            if event["type"] == "hourly_tick" {
                events += 1;
                assert_eq!(event["ap_refilled"], false);
                assert_eq!(event["settled"], settled);
                assert_eq!(event["point_settlement_elapsed_ticks"], expected);
                if settled {
                    assert_eq!(event["settlement_deltas"]["1"], 100);
                }
            }
        }
        assert_eq!(events, i32::from(!expired));
    }
}

#[tokio::test]
async fn settlement_persists_across_restart_manual_tick_and_resets_on_rollover() {
    let dir = std::env::temp_dir().join(format!("seiryokuzu-settle-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("test.sqlite");
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].set_core(true);
    board.set_development_in_place(10, 10, 1);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
        tx.commit().await.unwrap();
    }
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, created_at)
         VALUES (1, 1, 'Persist', 1, 1, 1, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE game_settings SET value = '9' WHERE key = 'point_settlement_elapsed_ticks'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let reopened = crate::db::init_db(&db_path).await.unwrap();
    let (loaded_board, loaded_params) = crate::db::load_or_init_board(&reopened, 1, None).await.unwrap();
    let state = AppState::new(test_config(), reopened, loaded_board, loaded_params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let elapsed_saved: u16 = crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks")
        .await
        .unwrap()
        .parse()
        .unwrap();
    state.point_settlement_elapsed_ticks.store(elapsed_saved, Ordering::Release);
    state.game_rules.write().point_settlement_interval_ticks = 10;

    // 再起動直後の手動最終Tickでelapsed=9->10到達し決算される。
    state.game_rules.write().max_ticks = 1;
    *state.tick_catchup_min_minute.write() = Some(i64::MAX);
    let now = crate::season::cycle_start_utc(1, state.current_schedule());
    let tick = state.execute_manual_tick_with_clock_and_op_id(|| now, Some("last".into()))
        .await.unwrap();
    assert_eq!(tick.tick_number, 1);
    assert_eq!(state.phase_at(now), SeasonPhase::Frozen);
    let rules = state.current_game_rules();
    state.pool.close().await;
    let reopened = crate::db::init_db(&db_path).await.unwrap();
    let (board, params) = crate::db::load_or_init_board(&reopened, 1, None).await.unwrap();
    let state = AppState::new(test_config(), reopened, board, params, 1);
    *state.game_rules.write() = rules;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = crate::db::load_setting(&state.pool, "manual_tick_offset")
        .await.unwrap().parse().unwrap();
    let frozen = crate::db::load_setting(&state.pool, "auto_frozen_season_id")
        .await.unwrap().parse().unwrap();
    state.auto_frozen_season_id.store(frozen, Ordering::Release);
    let elapsed = crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks")
        .await.unwrap().parse().unwrap();
    state.point_settlement_elapsed_ticks.store(elapsed, Ordering::Release);
    // 起動ごとに盤面世代が変わるため、再送は保存済みの凍結状態で拒否される。
    assert_eq!(state.phase_at(now), SeasonPhase::Frozen);
    assert!(state.execute_manual_tick_with_clock_and_op_id(|| now, Some("last".into()))
        .await.unwrap_err().contains("凍結"));
    let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%ポイント決算実施%'")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(logs, 1);
    let pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(pts, 10);
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);
    assert_eq!(
        crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks").await.as_deref(),
        Some("0")
    );

    // マップ再生成／シーズンリセットで elapsed が 0 にリセットされる
    state.point_settlement_elapsed_ticks.store(7, Ordering::Release);
    crate::db::save_setting(&state.pool, "point_settlement_elapsed_ticks", "7").await.unwrap();
    state.regenerate_map(loaded_params.clone()).await.unwrap();
    assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);
    assert_eq!(
        crate::db::load_setting(&state.pool, "point_settlement_elapsed_ticks").await.as_deref(),
        Some("0")
    );
    drop(state);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn extinction_loot_awards_half_positive_and_zero_for_non_positive_across_encirclement_and_auto_paint() {
    for start in [None, Some(i64::MIN + 5), Some(i64::MAX - 1), Some(100)] {
        check_loot_balance(start).await;
    }
}

async fn check_loot_balance(start: Option<i64>) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let now = now_rfc3339();

    // 勢力1(攻撃): (10,10) 中核 + (20,20) の包囲壁（(19,19)を中核にして壁が補給切れしないようにする）
    let c1 = board.idx(10, 10);
    board.cells[c1].faction_id = 1;
    board.cells[c1].color_id = 1;
    board.cells[c1].layers = 1;
    board.cells[c1].set_core(true);
    let w_core = board.idx(19, 19);
    board.cells[w_core].faction_id = 1;
    board.cells[w_core].color_id = 1;
    board.cells[w_core].layers = 1;
    board.cells[w_core].set_core(true);
    for y in 19..=21usize {
        for x in 19..=21usize {
            if x != 20 || y != 20 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                board.cells[idx].layers = 1;
            }
        }
    }
    // 勢力2(包囲滅亡対象, 残高101 -> +50): 孤立非中核 (20,20) のみ（中核なし）
    let v2 = board.idx(20, 20);
    board.cells[v2].faction_id = 2;
    board.cells[v2].color_id = 2;
    board.cells[v2].layers = 1;
    // 勢力3(自動塗り滅亡対象, 残高-100 -> 0): 中核 (11,10)
    let v3 = board.idx(11, 10);
    board.cells[v3].faction_id = 3;
    board.cells[v3].color_id = 3;
    board.cells[v3].layers = 1;
    board.cells[v3].set_core(true);
    // 勢力4(自動塗り滅亡対象, 残高0 -> 0): 中核 (10,11)
    let v4 = board.idx(10, 11);
    board.cells[v4].faction_id = 4;
    board.cells[v4].color_id = 4;
    board.cells[v4].layers = 1;
    board.cells[v4].set_core(true);
    if start.is_some() {
        for idx in [c1, w_core, v3, v4] { board.cell_development[idx] = 1; }
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut r = state.game_rules.write();
        r.encirclement_capture_ticks = 1;
        r.supply_cut_abandon_ticks = 0;
        r.point_settlement_interval_ticks = if start.is_some() { 1 } else { 10 };
        // 中核2マスの収入20、占領地8マスの維持費40。
        r.occupied_base_upkeep = 5;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 0;
        ap.refill_max = 0;
    }
    for (fid, name, terr, core, pts) in [
        (1i64, "Att", 9i64, 2i64, start.unwrap_or(0)),
        (2, "VicEncPos", 1, 1, if start.is_some() { 0 } else { 101 }),
        (3, "VicAutoNeg", 1, 1, if start.is_some() { 30 } else { -100 }),
        (4, "VicAutoZero", 1, 1, if start.is_some() { 50 } else { 0 }),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, points, allow_auto_paint, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1, 1, ?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(terr)
        .bind(core)
        .bind(pts)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for other in [2i64, 3, 4] {
        sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, ?, ?)")
            .bind(other)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    let targets = serde_json::json!({
        "rects": [],
        "cells": [{"x": 11, "y": 10}, {"x": 10, "y": 11}]
    })
    .to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_reserve_ap, auto_paint_mode, auto_paint_target_layers, auto_paint_targets, created_at)
         VALUES (1, 'att_auto', 'h', 100, 1, 1, 0, 'targeted', 1, ?, ?)",
    )
    .bind(&targets)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut rx = state.broadcast_tx.subscribe();
    if start == Some(i64::MIN + 5) {
        sqlx::query("CREATE TRIGGER fail_balance BEFORE UPDATE OF points ON factions
                     BEGIN SELECT RAISE(ABORT,'rollback'); END").execute(&state.pool).await.unwrap();
        assert!(state.execute_hourly_tick(true).await.is_err());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT points FROM factions WHERE id=1")
            .fetch_one(&state.pool).await.unwrap(), start.unwrap());
        sqlx::query("DROP TRIGGER fail_balance").execute(&state.pool).await.unwrap();
    }
    state.execute_hourly_tick(true).await.unwrap();

    let att_pts: i64 = sqlx::query_scalar("SELECT points FROM factions WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    if let Some(before) = start {
        let settled = before.saturating_sub(20);
        assert_eq!(att_pts, settled.saturating_add(50));
        let mut saw = false;
        while let Ok(frame) = rx.try_recv() {
            if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                if event["type"] == "hourly_tick" {
                    assert_eq!(event["settlement_deltas"]["1"], settled - before);
                    saw = true;
                }
            }
        }
        assert!(saw);
        return;
    }
    assert_eq!(att_pts, 50, "包囲滅亡101->+50、自動塗り滅亡-100->0、0->0 となり合計+50になるべき");
    let loot_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary LIKE '%滅亡報酬：%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(loot_logs, 1);
}

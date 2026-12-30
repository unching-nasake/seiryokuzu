use super::*;

#[tokio::test]
async fn debug_bot_develops_core_without_cell_diffs_and_updates_dev_version() {
    // 陸地すべてを勢力 1 が占領した盤面（cell_diffs は常に空になる）
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for y in 0..100 {
        for x in 0..100 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cell_development[idx] = 1;
            if x == 10 && y == 10 {
                board.cells[idx].set_core(true);
            }
        }
    }
    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();

    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
         VALUES (1, ?, '王国A', 1, 1, 0, -50, '2026')",
    )
    .bind(season_id)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
         VALUES (1, 'u1', 'h', 500, 1, 1, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
         VALUES (1, 1, 0, '2026', 0, 0)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let before_dev_ver = state.dev_snapshot_version.load(std::sync::atomic::Ordering::Acquire);
    let mut rx = state.broadcast_diff_tx.subscribe();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 11,
            max_tactical_actions_per_step: 1,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    let report = run_step(&state).await.expect("develop step should succeed");
    assert_eq!(report.tactics.developments, 1);
    assert_eq!(report.tactical_actions, 1);
    assert_eq!(state.board.read().development_at(10, 10), 2);
    assert!(state.dev_snapshot_version.load(std::sync::atomic::Ordering::Acquire) > before_dev_ver);
    assert!(rx.try_recv().is_ok(), "dev_diffs が配信されるべき");

    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap, 450, "開発度 1 -> 2 は 50 AP を消費する");

    let saved_dev_chunks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cell_development_chunks WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(saved_dev_chunks >= 1, "開発度チャンクが DB 保存されるべき");
}

#[tokio::test]
async fn debug_bot_triggers_distribute_ap_during_war_when_points_sufficient() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    let dist_cost = state.current_game_rules().point_ap_distribution_cost;
    let dist_ticks = state.current_game_rules().point_ap_distribution_ticks;
    let ap_cfg = state.current_ap_config();
    let (min_total, max_total) =
        crate::board::ap_distribution_range(ap_cfg.refill_min, ap_cfg.refill_max, dist_ticks);
    let max_ap = state.effective_ap_bounds_at(chrono::Utc::now()).0;

    for (fid, name, pts, ap) in [
        (1i64, "王国A", dist_cost + 50_000, 10i64),
        (2i64, "帝国B", 0i64, max_ap),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, ap_grant_cooldown_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?, 0, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(pts)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
        .bind(ap)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
            .await
            .unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 3,
            max_tactical_actions_per_step: 0,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    let report = run_step(&state).await.expect("refill step should succeed");
    assert_eq!(report.strategy.ap_refills_triggered, 1);

    let (pts, cd): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pts, 50_000);
    assert_eq!(
        cd,
        i64::from(state.current_game_rules().point_ap_grant_cooldown_ticks)
    );
    let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let expected_lo = (10 + min_total).min(max_ap);
    let expected_hi = (10 + max_total).min(max_ap);
    assert!(
        (expected_lo..=expected_hi).contains(&u1_ap),
        "u1_ap={u1_ap} should be in {expected_lo}..={expected_hi}"
    );

    // 勢力通知履歴に「APチャージ」が保存されていること
    let notifs: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT user_id, kind, title FROM user_notifications WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        notifs,
        vec![(1, "faction".to_string(), "APチャージ".to_string())]
    );
}

#[tokio::test]
async fn debug_bot_refill_notification_rolls_back_on_tx_failure() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    let refill_cost = state.current_game_rules().point_ap_distribution_cost;

    for (fid, name, pts, ap) in [
        (1i64, "王国A", refill_cost + 50_000, 10i64),
        (2i64, "帝国B", 0i64, 100i64),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, ap_grant_cooldown_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?, 0, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(pts)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
        .bind(ap)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
            .await
            .unwrap();
    }

    // user_notifications への INSERT を失敗させるトリガで TX ロールバックを検証
    sqlx::query(
        "CREATE TRIGGER fail_notif_insert
         BEFORE INSERT ON user_notifications
         BEGIN
             SELECT RAISE(ABORT, 'injected notification failure');
         END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 3,
            max_tactical_actions_per_step: 0,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    let err = run_step(&state).await.expect_err("should rollback on notif failure");
    assert!(err.contains("経済アクション失敗"), "unexpected error: {err}");

    let (pts, cd): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pts, refill_cost + 50_000, "ロールバック時はポイント減算されない");
    assert_eq!(cd, 0, "ロールバック時はクールダウンが設定されない");
    let notif_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(notif_cnt, 0, "ロールバック時は通知も残らない");
}

#[test]
fn debug_bot_deficit_faction_prioritizes_core_development() {
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for y in 0..100 {
        for x in 0..100 {
            let idx = board.idx(x, y);
            let fid = if x < 50 { 1u16 } else { 2u16 };
            board.cells[idx].faction_id = fid;
            board.cells[idx].color_id = fid as u8;
            board.cell_development[idx] = 1;
            if (x == 10 && y == 50) || (x == 90 && y == 50) {
                board.cells[idx].set_core(true);
            }
        }
    }
    let summary = BoardSummary::from_board(&board);
    let wars = HashSet::new();
    let subjects = HashMap::new();
    let personalities = HashMap::new();
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 10,
            upkeep: 100,
            tribute_delta: 0,
            net: -90,
        },
    );
    economy_by_fid.insert(
        2u16,
        crate::board::FactionEconomySnapshot {
            income: 100,
            upkeep: 10,
            tribute_delta: 0,
            net: 90,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1u16, -50);
    faction_points.insert(2u16, 1000);
    let cost_cfg = state_cost_cfg_default();
    let econ_ctx = tactics::TacticalEconomyContext {
        max_development: 5,
        cost_cfg: &cost_cfg,
        economy_by_fid: &economy_by_fid,
        faction_points: &faction_points,
        max_actor_ap_by_fid: None,
        reserve_ap_by_fid: None,
    };
    let mut rng = profile::BotRng::new(77);
    let (cands, _) = tactics::collect_tactical_candidates_with_economy(
        &board,
        &summary,
        &wars,
        &subjects,
        5,
        &personalities,
        Some(&econ_ctx),
        &mut rng,
        Instant::now() + std::time::Duration::from_secs(5),
        32,
    );
    let dev_cands: Vec<_> = cands
        .iter()
        .filter(|c| matches!(c.reason, tactics::TacticalReason::CoreDevelop))
        .collect();
    assert_eq!(dev_cands.len(), 2);
    assert_eq!(dev_cands[0].fid, 1, "赤字勢力の中核開発が黒字勢力より優先されるべき");
    assert!(dev_cands[0].score > dev_cands[1].score);
}

#[tokio::test]
async fn debug_bot_unaffordable_dev_cores_do_not_starve_eastern_frontline() {
    // 幅 500x100: 西側各行に AP 不足の勢力 1 の Lv1 中核を多数配置し、
    // 東側に AP 十分な勢力 2 と勢力 3 の交戦前線を配置する。
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 500usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..h {
        for x in 0..w {
            let idx = board.idx(x, y);
            board.cell_development[idx] = 1;
            if x < 200 {
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                if x < 10 {
                    board.cells[idx].set_core(true);
                }
            } else if x < 350 {
                board.cells[idx].faction_id = 2;
                board.cells[idx].color_id = 2;
                if x == 349 && y == 50 {
                    board.cells[idx].set_core(true);
                }
            } else {
                board.cells[idx].faction_id = 3;
                board.cells[idx].color_id = 3;
                if x == 352 && y == 50 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }
    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name, pts, ap) in [
        (1i64, "西国A", -100i64, 49i64),  // 開発費(50 AP)未満
        (2i64, "東国B", 0i64, 500i64),
        (3i64, "東国C", 0i64, 500i64),
    ] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .bind(pts)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
        .bind(ap)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
            .await
            .unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 5,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    let report = run_step(&state).await.expect("step should succeed");
    let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(u1_ap, 49, "AP 不足の勢力 1 は開発を実行できない");
    {
        let board = state.board.read();
        for y in 0..h {
            for x in 0..10 {
                assert_eq!(board.development_at(x, y), 1, "勢力 1 の中核は開発されない");
            }
        }
    }
    assert!(
        report.tactical_actions >= 1,
        "西側の開発不能中核で候補枠を埋めず、東側の戦術が実行されるべき"
    );
    assert!(
        report.tactics.core_defenses >= 1,
        "東側の前線防衛が実行されるべき"
    );
}

#[tokio::test]
async fn debug_bot_economy_cache_reuses_unchanged_and_recomputes_on_change() {
    let state = setup_test_state().await;
    let mut cache = StepEconomyCache::new();
    assert_eq!(cache.computed_count, 0);

    let wars = HashSet::new();
    let prots: Vec<(u16, u16)> = Vec::new();
    let first = cache.get_or_compute(&state, &wars, &prots).clone();
    assert_eq!(cache.computed_count, 1);

    // 同一入力なら再計算されない
    let second = cache.get_or_compute(&state, &wars, &prots).clone();
    assert_eq!(cache.computed_count, 1);
    assert_eq!(first, second);

    // 保護関係が変われば再計算される
    let prots_changed = vec![(1u16, 2u16)];
    let third = cache.get_or_compute(&state, &wars, &prots_changed).clone();
    assert_eq!(cache.computed_count, 2);
    assert_eq!(cache.last_protectorates, prots_changed);
    assert!(third.get(&1).is_some());

    // 戦争が変われば再計算される
    let mut wars_changed = HashSet::new();
    wars_changed.insert((1u16, 2u16));
    let _fourth = cache.get_or_compute(&state, &wars_changed, &prots_changed);
    assert_eq!(cache.computed_count, 3);
    assert_eq!(cache.last_wars, wars_changed);
}

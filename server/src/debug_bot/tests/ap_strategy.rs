use super::*;
use crate::debug_bot::profile::{BotPersonality, FactionApPlan};
use crate::debug_bot::strategy::ApScale;

async fn setup_two_faction_with_members(ap1: i64, ap2: i64) -> AppState {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name, ap) in [(1i64, "王国A", ap1), (2i64, "帝国B", ap2)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (?, ?, ?, ?, ?, 0, 1000, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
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
    state
}

#[tokio::test]
async fn low_cap_bot_can_paint_after_refill_without_spending_planned_savings() {
    let state = setup_two_faction_with_members(20, 20).await;
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 20;
        ap.initial_ap = 20;
        ap.refill_min = 1;
        ap.refill_max = 1;
        ap.validate().unwrap();
    }
    // 自国中核の隣に1 APの空き地を1つだけ残す。もう一方は人間の設定を維持する。
    let mut terrain = vec![0; 10000];
    for i in [1010, 1011, 8080] {
        terrain[i] = 1;
    }
    let mut board = Board::from_terrain(100, 100, &terrain);
    for (i, fid) in [(1010, 1), (8080, 2)] {
        board.cells[i].faction_id = fid;
        board.cells[i].color_id = fid as u8;
        board.cells[i].layers = 1;
        board.cells[i].set_core(true);
    }
    let mut summary = strategy::BoardSummary::from_board(&board);
    *state.board.write() = board;
    sqlx::query("UPDATE users SET auto_paint_target_layers=1")
        .execute(&state.pool).await.unwrap();
    sqlx::query("UPDATE factions SET territory_count=1, core_count=1, initial_core_used=1, ever_had_territory=1")
        .execute(&state.pool).await.unwrap();
    let mut conn = state.pool.acquire().await.unwrap();
    for (war, danger, plan, points, cap, expected) in [
        (false, false, Some(FactionApPlan::DefenseReserve { target_ap: 30 }), 0, 20, 20),
        (true, true, None, 0, 20, 0),
        (true, false, Some(FactionApPlan::OffensiveBurst { until_step: 5 }), 0, 20, 0),
        (true, false, None, 0, 10000, 25),
        (true, false, None, 0, 20, 10),
        (false, false, None, -1, 10000, 50),
        (false, false, None, -1, 20, 10),
    ] {
        summary.core_threatened_by.clear();
        if danger {
            summary.core_threatened_by.entry(1).or_default().insert(2);
        }
        let wars = if war { HashSet::from([(1, 2)]) } else { HashSet::new() };
        let plans = plan.into_iter().map(|p| (1, p)).collect();
        strategy::apply_auto_paint_strategy_updates(
            &mut conn, 1, &summary, &HashMap::new(), &wars, &HashMap::new(), &plans,
            None, &HashMap::from([(1, points)]), &HashSet::from([2]), cap,
        ).await.unwrap();
        let reserves: Vec<i64> = sqlx::query_scalar("SELECT auto_paint_reserve_ap FROM users ORDER BY id")
            .fetch_all(&mut *conn).await.unwrap();
        assert_eq!(reserves, [expected, 100]);
    }
    drop(conn);
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(state.board.read().cells[1011].faction_id, 1);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap, 19, "上限20 AP - 隣接塗り1 AP");
}

#[test]
fn ap_scale_adapts_to_default_and_low_max_ap() {
    // デフォルト: max_ap=10_000, refill=10..50 (avg=30)
    let default_scale = ApScale::from_bounds(10_000, 10, 50);
    assert_eq!(default_scale.avg_refill, 30);
    assert_eq!(default_scale.min_immediate_war_ap(), 30);
    assert_eq!(default_scale.invasion_target_ap(BotPersonality::Aggressive), 120);
    assert_eq!(default_scale.invasion_target_ap(BotPersonality::Opportunist), 90);
    assert_eq!(default_scale.truce_prep_target_ap(BotPersonality::Aggressive, true), 120);
    assert_eq!(default_scale.truce_prep_target_ap(BotPersonality::Defensive, false), 90);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Defensive, false), 60);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Expansionist, true), 60);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Aggressive, false), 30);

    // 低上限: max_ap=100, refill=10..30 (avg=20)
    let low_scale = ApScale::from_bounds(100, 10, 30);
    assert_eq!(low_scale.avg_refill, 20);
    assert_eq!(low_scale.min_immediate_war_ap(), 20);
    assert_eq!(low_scale.invasion_target_ap(BotPersonality::Aggressive), 50);
    assert_eq!(low_scale.truce_prep_target_ap(BotPersonality::Aggressive, true), 45);
    assert_eq!(low_scale.truce_prep_target_ap(BotPersonality::Defensive, false), 40);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Defensive, false), 30);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Expansionist, true), 25);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Aggressive, false), 15);
}

#[tokio::test]
async fn invasion_prep_reserves_ap_and_launches_war_with_burst_when_ready() {
    // 勢力1 (Aggressive, 低 AP=20) と勢力2 (Defensive, 低 AP=20)
    // 決算黒字 (net > 0) になるよう、隣接する小領土 (各 3x3、中核1マス) に整える
    let state = setup_two_faction_with_members(20, 20).await;
    {
        let mut board = state.board.write();
        // 勢力1・2の中核クラスタが空き地に接せず拡張完了した状態（周囲は海）にする
        for cell in &mut board.cells {
            cell.faction_id = 0;
            cell.color_id = 0;
            cell.set_core(false);
            cell.terrain &= !0x01;
        }
        for y in 49..52 {
            for x in 47..50 {
                let idx = board.idx(x, y);
                board.cells[idx].terrain |= 0x01;
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                board.cell_development[idx] = 1;
            }
            for x in 50..53 {
                let idx = board.idx(x, y);
                board.cells[idx].terrain |= 0x01;
                board.cells[idx].faction_id = 2;
                board.cells[idx].color_id = 2;
                board.cell_development[idx] = 1;
            }
        }
        let c1 = board.idx(49, 50);
        board.cells[c1].set_core(true);
        let c2 = board.idx(51, 50);
        board.cells[c2].set_core(true);
    }
    let season_id = state.current_season_id();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 12,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
    }

    // 1 ステップ目: AP 不足のため即宣戦せず PreparingInvasion に遷移して reserve 設定を維持する
    let rep1 = run_step(&state).await.expect("step 1 should succeed");
    assert_eq!(rep1.strategy.wars_declared, 0);
    assert!(rep1.strategy.invasion_preps_started >= 1);

    let (prep_fid, target_fid, target_ap) = {
        let rt = state.debug_bot.lock();
        rt.ap_plans
            .iter()
            .find_map(|(&fid, plan)| match *plan {
                FactionApPlan::PreparingInvasion {
                    target_fid,
                    target_ap,
                    ..
                } => Some((fid, target_fid, target_ap)),
                _ => None,
            })
            .expect("PreparingInvasion should be registered")
    };
    let (mode1, reserve1): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = ?",
    )
    .bind(prep_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(mode1, "reserve");
    assert_eq!(reserve1, target_ap);

    // 2 ステップ目: AP 未達の間は開戦せず reserve が解除されない
    sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
        .bind((target_ap - 10).max(0))
        .bind(prep_fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let rep2 = run_step(&state).await.expect("step 2 should succeed");
    assert_eq!(rep2.strategy.wars_declared, 0);
    let (mode2, reserve2): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = ?",
    )
    .bind(prep_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(mode2, "reserve");
    assert_eq!(reserve2, target_ap);

    // 3 ステップ目: AP が目標値に達すると計画宣戦を実行し OffensiveBurst (温存0 AP) に切り替わる
    sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
        .bind(target_ap)
        .bind(prep_fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let rep3 = run_step(&state).await.expect("step 3 should succeed");
    assert_eq!(rep3.strategy.wars_declared, 1);
    assert_eq!(rep3.strategy.invasion_preps_launched, 1);

    let war_exists: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
    )
    .bind(season_id)
    .bind(prep_fid.min(target_fid))
    .bind(prep_fid.max(target_fid))
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(war_exists, 1);

    let plan_after = state.debug_bot.lock().ap_plans.get(&prep_fid).copied();
    assert!(
        matches!(plan_after, Some(FactionApPlan::OffensiveBurst { .. })),
        "開戦後は OffensiveBurst へ遷移するべき: {plan_after:?}"
    );
    let (mode3, reserve3): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = ?",
    )
    .bind(prep_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(mode3, "reserve");
    assert_eq!(reserve3, 0);
}

#[tokio::test]
async fn tactics_respects_reserve_floor_for_non_urgent_and_allows_urgent_actions() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // y=0 は海、勢力1 (黒字 + 中核 Lv1 + 未占領沿岸隣接), 勢力2 (敵、離隔せず y=5 付近で中核防衛試験用)
    let w = 100usize;
    let h = 100usize;
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    // 決算黒字 (net > 0) になるよう 4x2 = 8 マス（中核1マス）に収める
    for y in 1..3 {
        for x in 1..5 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
            board.cell_development[idx] = 1;
        }
    }
    let core1 = board.idx(2, 1);
    board.cells[core1].set_core(true);

    // 勢力2 は x=40..44 で平時は勢力1と非隣接（強い敵でもないよう領土同程度）
    for y in 1..3 {
        for x in 40..44 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 2;
            board.cell_development[idx] = 1;
        }
    }
    let core2 = board.idx(42, 1);
    board.cells[core2].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name, pts, ap) in [(1i64, "黒字A", 50_000i64, 150i64), (2i64, "黒字B", 50_000i64, 0i64)] {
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
        .bind(format!("u{fid}"))
        .bind(ap)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 21,
            max_tactical_actions_per_step: 20,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    // 1. 直接 tactics を呼び出して reserve_ap=150 のとき ap=150 では開発も沿岸拡張も消費しない
    {
        let mut ap_plans = HashMap::new();
        ap_plans.insert(
            1i64,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 150,
                started_step: 1,
                deadline_step: 20,
            },
        );
        let summary = {
            let b = state.board.read();
            strategy::BoardSummary::from_board(&b)
        };
        let wars = HashSet::new();
        let prots = Vec::new();
        let econ = {
            let b = state.board.read();
            crate::board::compute_all_factions_economy(
                &b,
                &HashSet::new(),
                &prots,
                &state.current_cost_config(),
                &state.current_game_rules(),
            )
        };
        let mut pts_map = HashMap::new();
        pts_map.insert(1u16, 50_000i64);
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let plan = tactics::run_tactical_step(
            &state,
            &mut tx,
            season_id,
            &summary,
            &wars,
            &HashMap::new(),
            &econ,
            &pts_map,
            &ap_plans,
            &HashSet::new(),
            &state.debug_bot.lock().config.clone(),
            &HashMap::new(),
            &mut profile::BotRng::new(21),
        )
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(plan.report.developments, 0, "温存ライン内の黒字開発は抑止されるべき");
        assert_eq!(plan.report.coastal_landings, 0, "温存ライン内の沿岸拡張は抑止されるべき");
    }

    // 2. ap=255 (温存 150 + 開発費 100 + 余剰 5) なら余剰分だけ実行され、ap >= 150 が維持される
    sqlx::query("UPDATE users SET ap = 255 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut ap_plans = HashMap::new();
        ap_plans.insert(
            1i64,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 150,
                started_step: 1,
                deadline_step: 20,
            },
        );
        let summary = {
            let b = state.board.read();
            strategy::BoardSummary::from_board(&b)
        };
        let econ = {
            let b = state.board.read();
            crate::board::compute_all_factions_economy(
                &b,
                &HashSet::new(),
                &[],
                &state.current_cost_config(),
                &state.current_game_rules(),
            )
        };
        let mut pts_map = HashMap::new();
        pts_map.insert(1u16, 50_000i64);
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let plan = tactics::run_tactical_step(
            &state,
            &mut tx,
            season_id,
            &summary,
            &HashSet::new(),
            &HashMap::new(),
            &econ,
            &pts_map,
            &ap_plans,
            &HashSet::new(),
            &state.debug_bot.lock().config.clone(),
            &HashMap::new(),
            &mut profile::BotRng::new(21),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(plan.report.developments, 1, "余剰 AP があるときは黒字開発できる");
        let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert!(ap_after >= 150, "温存ライン 150 を下回ってはならない: ap_after={ap_after}");
    }

    // 3. 緊急アクション（赤字時の CoreDevelop および交戦中の CoreDefense）は温存ラインを下回っても実行される
    sqlx::query("UPDATE users SET ap = 120 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut ap_plans = HashMap::new();
        ap_plans.insert(1i64, FactionApPlan::DefenseReserve { target_ap: 150 });
        let mut pts_map = HashMap::new();
        pts_map.insert(1u16, -50i64); // 赤字
        let summary = {
            let b = state.board.read();
            strategy::BoardSummary::from_board(&b)
        };
        let econ = {
            let b = state.board.read();
            crate::board::compute_all_factions_economy(
                &b,
                &HashSet::new(),
                &[],
                &state.current_cost_config(),
                &state.current_game_rules(),
            )
        };
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let plan_deficit = tactics::run_tactical_step(
            &state,
            &mut tx,
            season_id,
            &summary,
            &HashSet::new(),
            &HashMap::new(),
            &econ,
            &pts_map,
            &ap_plans,
            &HashSet::new(),
            &state.debug_bot.lock().config.clone(),
            &HashMap::new(),
            &mut profile::BotRng::new(21),
        )
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(plan_deficit.report.developments, 1, "赤字時の緊急開発は温存制限を免除される");

        // 勢力1の中核 (2,1) に敵勢力2を隣接させ、交戦状態なら温存中でも CoreDefense を実行する
        {
            let mut b = state.board.write();
            let idx = b.idx(3, 1);
            b.cells[idx].faction_id = 2;
            b.cells[idx].color_id = 2;
        }
        let summary_war = {
            let b = state.board.read();
            strategy::BoardSummary::from_board(&b)
        };
        let mut wars = HashSet::new();
        wars.insert((1i64, 2i64));
        let mut pts_pos = HashMap::new();
        pts_pos.insert(1u16, 50_000i64);
        let mut tx2 = db::begin_immediate(&state.pool).await.unwrap();
        let plan_def = tactics::run_tactical_step(
            &state,
            &mut tx2,
            season_id,
            &summary_war,
            &wars,
            &HashMap::new(),
            &econ,
            &pts_pos,
            &ap_plans,
            &HashSet::new(),
            &state.debug_bot.lock().config.clone(),
            &HashMap::new(),
            &mut profile::BotRng::new(21),
        )
        .await
        .unwrap();
        tx2.rollback().await.unwrap();
        assert!(plan_def.report.core_defenses >= 1, "中核防衛は温存を切り崩して実行されるべき");
    }
}

#[tokio::test]
async fn defense_reserve_protects_defensive_or_threatened_and_releases_on_war() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 勢力1 (Defensive, 隣接あり), 勢力2 (強敵・勢力1の2倍以上), 勢力3 (孤立 Expansionist・空き地隣接のみ)
    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..20 {
        for x in 0..10 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 1;
        }
    }
    let core1 = board.idx(2, 2);
    board.cells[core1].set_core(true);
    for y in 0..20 {
        for x in 10..40 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 2;
            board.cells[idx].color_id = 2;
        }
    }
    let core2 = board.idx(25, 10);
    board.cells[core2].set_core(true);
    for y in 70..80 {
        for x in 70..80 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 3;
            board.cells[idx].color_id = 3;
        }
    }
    let core3 = board.idx(75, 75);
    board.cells[core3].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "防衛A"), (2, "強敵B"), (3, "孤立C")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (?, ?, ?, ?, ?, 0, 1000, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 100, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 31,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Defensive);
        rt.personalities.insert(2, BotPersonality::Expansionist);
        rt.personalities.insert(3, BotPersonality::Expansionist);
    }

    let rep1 = run_step(&state).await.expect("defense reserve step should succeed");
    assert!(rep1.strategy.defense_reserves_active >= 1);

    let (u1_mode, u1_res): (String, i64) =
        sqlx::query_as("SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u1_mode, "reserve");
    assert!(u1_res > 0);

    let (u3_mode, u3_res): (String, i64) =
        sqlx::query_as("SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 3")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u3_mode, "reserve");
    assert_eq!(u3_res, 25, "防衛備蓄なしの通常温存額");

    // 勢力1と2が開戦すると即座に平時の備蓄を解除する
    {
        let mut db_conn = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026")
            .await
            .unwrap();
    }
    run_step(&state).await.expect("war step should succeed");
    let (u1_mode_war, u1_res_war): (String, i64) =
        sqlx::query_as("SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u1_mode_war, "reserve");
    assert_eq!(u1_res_war, 25, "中核危機のない交戦時は通常温存額に戻す");
}

#[tokio::test]
async fn truce_prep_activates_near_expiry_and_stays_inactive_when_far() {
    let state = setup_two_faction_with_members(100, 100).await;
    let season_id = state.current_season_id();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (?, 1, 2, 20, '2026')",
    )
    .bind(season_id)
    .execute(&state.pool)
    .await
    .unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 41,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
    }

    // 残り 20 tick では停戦明け備蓄は発動しない
    let rep_far = run_step(&state).await.expect("far truce step should succeed");
    assert_eq!(rep_far.strategy.truce_preps_active, 0);
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::TrucePrep { .. })
    ));

    // 残り 4 tick（ウィンドウ内）になると TrucePrep が発動し、reserve AP が引き上げられる
    sqlx::query("UPDATE diplomacy_truces SET remaining_ticks = 4 WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    let rep_near = run_step(&state).await.expect("near truce step should succeed");
    assert_eq!(rep_near.strategy.truce_preps_active, 2);

    let (p1, p2) = {
        let rt = state.debug_bot.lock();
        (rt.ap_plans.get(&1).copied(), rt.ap_plans.get(&2).copied())
    };
    let (Some(FactionApPlan::TrucePrep { target_ap: t1, remaining_ticks: r1, .. }), Some(FactionApPlan::TrucePrep { target_ap: t2, .. })) = (p1, p2) else {
        panic!("双方とも TrucePrep に遷移するべき: p1={p1:?}, p2={p2:?}");
    };
    assert_eq!(r1, 4);
    let scale = ApScale::from_state(&state);
    assert_eq!(t1, scale.truce_prep_target_ap(BotPersonality::Aggressive, true));
    assert_eq!(t2, scale.truce_prep_target_ap(BotPersonality::Defensive, false));

    let (mode1, res1): (String, i64) =
        sqlx::query_as("SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(mode1, "reserve");
    assert_eq!(res1, t1);
}

#[tokio::test]
async fn ap_plans_rollback_on_tx_failure_and_skip_human_factions_and_cancel_invalid_prep() {
    let state = setup_two_faction_with_members(100, 100).await;
    let season_id = state.current_season_id();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 51,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );

    // 1. 人間リーダー勢力 (1) は ap_plans に登録されない
    let mgen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 1);
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 200,
                started_step: 0,
                deadline_step: 10,
            },
        );
    }
    run_step(&state).await.expect("step with human leader");
    assert!(
        !state.debug_bot.lock().ap_plans.contains_key(&1),
        "人間リーダー勢力は ap_plans から除外されるべき"
    );
    state.ws_user_counts.remove(&(mgen, 1));

    // 2. 期限内・非同盟の対照では正の war_declare_prob・非外交 step で計画が保持される
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 52,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            max_tactical_actions_per_step: 0,
            diplomacy_interval_steps: 10,
            ..Default::default()
        },
    );
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();
    let cfg_gen = state.debug_bot.lock().config_generation;
    let active_scope = profile::ApPlanScope {
        season_id,
        entity_generation: cur_gen.clone(),
        config_generation: cfg_gen,
    };
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Expansionist);
        rt.personalities.insert(2, BotPersonality::Expansionist);
        rt.ap_plan_scope = Some(active_scope.clone());
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 5, // step=1 は期限内
            },
        );
    }
    let rep_keep = run_step(&state).await.expect("valid prep keep step");
    assert!(!rep_keep.diplomacy_ran);
    assert!(
        matches!(
            state.debug_bot.lock().ap_plans.get(&1),
            Some(FactionApPlan::PreparingInvasion { target_fid: 2, deadline_step: 5, .. })
        ),
        "期限内かつ非同盟の対照では PreparingInvasion が保持されるべき"
    );

    // 2b. 期限切れによる個別失効（正の war_declare_prob・非外交 step）
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plan_scope = Some(active_scope.clone());
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 1, // 次は step=2 で期限切れ
            },
        );
    }
    let rep_exp = run_step(&state).await.expect("expired prep cancel step");
    assert!(!rep_exp.diplomacy_ran);
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::PreparingInvasion { .. })
    ));

    // 2c. 同盟化による個別失効（正の war_declare_prob・非外交 step・期限内）
    let aid = sqlx::query("INSERT INTO alliances (season_id, name, color_id) VALUES (?, '同盟X', 50)")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
    for (fid, des) in [(1i64, 1i64), (2, 0)] {
        sqlx::query(
            "INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated)
             VALUES (?, ?, ?, ?)",
        )
        .bind(season_id)
        .bind(aid)
        .bind(fid)
        .bind(des)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plan_scope = Some(active_scope.clone());
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 1,
                deadline_step: 20, // 期限内
            },
        );
    }
    let rep_ally = run_step(&state).await.expect("allied prep cancel step");
    assert!(!rep_ally.diplomacy_ran);
    assert!(
        !state.debug_bot.lock().ap_plans.contains_key(&1),
        "同盟化後は PreparingInvasion が解除され DefenseReserve にもならない"
    );

    // 2d. war_declare_prob = 0.0 による解除（期限内・非同盟でも失効）
    sqlx::query("DELETE FROM alliance_members WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM alliances WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 53,
            war_declare_prob: 0.0,
            max_tactical_actions_per_step: 0,
            diplomacy_interval_steps: 10,
            ..Default::default()
        },
    );
    let cfg_gen2 = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Expansionist);
        rt.personalities.insert(2, BotPersonality::Expansionist);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen.clone(),
            config_generation: cfg_gen2,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }
    run_step(&state).await.expect("war_declare_prob=0 cancel step");
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::PreparingInvasion { .. })
    ));

    // 3. TX 失敗時に state.debug_bot.lock().ap_plans が変更されない
    //    直前のステップで DefenseReserve が書込み済みになっている可能性があるため、
    //    トリガ設置前に users を別値へ戻して確実に UPDATE が走る状態を作る
    sqlx::query(
        "UPDATE users SET auto_paint_ap_mode = 'reserve', auto_paint_reserve_ap = 0 WHERE id = 1",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let expected_plan = FactionApPlan::DefenseReserve { target_ap: 150 };
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plans.clear();
        rt.ap_plans.insert(1, expected_plan);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: cfg_gen2,
        });
    }
    sqlx::query(
        "CREATE TRIGGER fail_users_update
         BEFORE UPDATE ON users
         BEGIN
             SELECT RAISE(ABORT, 'injected users update failure');
         END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    let err = run_step(&state).await.expect_err("should fail on users update trigger");
    assert!(err.contains("自動塗り方針更新失敗"), "unexpected error: {err}");
    let after_plans = state.debug_bot.lock().ap_plans.clone();
    assert_eq!(after_plans.len(), 1);
    assert_eq!(after_plans.get(&1), Some(&expected_plan));
}

async fn setup_small_adjacent_factions(factions: &[(i64, &str, i64, i64)]) -> AppState {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![0u8; w * h]);
    // 各勢力 3x3 の黒字領土を横一列に隣接配置（dev=1, 中核1マス、周囲は海で隣接空き地なし）
    for (i, &(fid, _, _, _)) in factions.iter().enumerate() {
        let x0 = 10 + i * 3;
        for y in 10..13 {
            for x in x0..(x0 + 3) {
                let idx = board.idx(x, y);
                board.cells[idx].terrain |= 0x01;
                board.cells[idx].faction_id = fid as u16;
                board.cells[idx].color_id = (fid % 250) as u8;
                board.cell_development[idx] = 1;
            }
        }
        let core_idx = board.idx(x0 + 1, 11);
        board.cells[core_idx].set_core(true);
    }

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for &(fid, name, pts, ap) in factions {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (?, ?, ?, ?, ?, 0, ?, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid % 250)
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
        .bind(format!("u{fid}"))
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
    state
}

#[tokio::test]
async fn ap_plan_scope_invalidates_on_entity_regen_and_preserves_same_scope() {
    let state = setup_small_adjacent_factions(&[(1, "王国A", 1000, 300), (2, "帝国B", 1000, 300)]).await;
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 61,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Defensive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen.clone(),
            config_generation: cfg_gen,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }

    // 1. 盤面再生成（entity_generation 更新）後に同じIDで新勢力を設立しても、旧計画で開戦しない
    {
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        db::reset_season_entities_in_tx(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
    }
    for (fid, name) in [(1i64, "新王国A"), (2, "新帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (?, ?, ?, ?, ?, 0, 1000, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 300, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("new_u{fid}"))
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
    let new_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_ne!(new_gen, cur_gen);

    let rep_regen = run_step(&state).await.expect("step after regen");
    assert_eq!(
        rep_regen.strategy.invasion_preps_launched, 0,
        "世代変更後の旧 AP 計画で計画宣戦してはならない"
    );

    // 2. 対照: 同一世代・同一設定世代なら計画を引き継いで計画宣戦できる
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    let cfg_gen_now = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: new_gen,
            config_generation: cfg_gen_now,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 1,
                deadline_step: 20,
            },
        );
    }
    let rep_same = run_step(&state).await.expect("step in same scope");
    assert_eq!(rep_same.strategy.invasion_preps_launched, 1);
    assert_eq!(rep_same.strategy.wars_declared, 1);
}

#[tokio::test]
async fn stale_step_aborts_on_concurrent_config_change() {
    let state = std::sync::Arc::new(
        setup_small_adjacent_factions(&[(1, "王国A", 1000, 300), (2, "帝国B", 1000, 300)]).await,
    );
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 62,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let old_cfg_gen = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: old_cfg_gen,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }

    let hook = std::sync::Arc::new(StepTestHook {
        before_commit_entered: tokio::sync::Notify::new(),
        before_commit_release: tokio::sync::Notify::new(),
    });
    let state_bg = std::sync::Arc::clone(&state);
    let hook_bg = std::sync::Arc::clone(&hook);
    let step_task = tokio::spawn(async move {
        run_step_checked_inner(&state_bg, &DebugBotStepRequest::default(), Some(&hook_bg)).await
    });

    // 旧 step が tx.commit() 直前に到達するのを待つ（早期終了時のデッドロック防止）
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        hook.before_commit_entered.notified(),
    )
    .await
    .expect("step task did not reach before_commit hook");

    // 並行で configure を実行し、計画を消去する
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 99,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    assert!(state.debug_bot.lock().ap_plans.is_empty());

    // 旧 step を解放すると Conflict で中止され、計画や DB 変更が復活しない
    hook.before_commit_release.notify_one();
    let res = step_task.await.unwrap();
    assert!(matches!(res, Err(DebugBotStepError::Conflict(_))));
    assert!(state.debug_bot.lock().ap_plans.is_empty());
    assert_eq!(state.debug_bot.lock().step_count, 0);
    let war_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_cnt, 0);
}

#[tokio::test]
async fn third_party_war_does_not_mark_invasion_or_truce_prep_as_launched_or_burst() {
    // 勢力2 (B) - 勢力1 (A) - 勢力3 (C) の順に隣接
    let state = setup_small_adjacent_factions(&[
        (2, "標的B", 1000, 300),
        (1, "主体A", 1000, 300),
        (3, "第三C", 1000, 300),
    ])
    .await;
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();

    // 1. A が B への PreparingInvasion 中、B と停戦して C に因縁宣戦しても計画成功・100%放出にならない
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (?, 1, 2, 10, '2026')",
    )
    .bind(season_id)
    .execute(&state.pool)
    .await
    .unwrap();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 71,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.personalities.insert(3, BotPersonality::Defensive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen.clone(),
            config_generation: cfg_gen,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }
    let mut declared_c = false;
    for _ in 0..10 {
        let rep = run_step_checked(
            &state,
            &DebugBotStepRequest {
                war_grudges: vec![(1, 3)],
                ..Default::default()
            },
        )
        .await
        .unwrap();
        if rep.strategy.wars_declared > 0 {
            declared_c = true;
            assert_eq!(rep.strategy.invasion_preps_launched, 0);
            assert!(!matches!(
                state.debug_bot.lock().ap_plans.get(&1),
                Some(FactionApPlan::OffensiveBurst { .. })
            ));
            let reserve: i64 = sqlx::query_scalar("SELECT auto_paint_reserve_ap FROM users WHERE id = 1")
                .fetch_one(&state.pool)
                .await
                .unwrap();
            assert_eq!(reserve, 25, "別相手への因縁宣戦では100%バーストしないべき");
            break;
        }
    }
    assert!(declared_c, "C への因縁宣戦自体は成功するべき");

    // 2. A が B との TrucePrep 中に C に通常宣戦しても OffensiveBurst にならない
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 72,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen2 = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.personalities.insert(3, BotPersonality::Defensive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen.clone(),
            config_generation: cfg_gen2,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::TrucePrep {
                opponent_fid: 2,
                target_ap: 210,
                remaining_ticks: 2,
            },
        );
    }
    let rep_truce_other = run_step(&state).await.unwrap();
    assert_eq!(rep_truce_other.strategy.wars_declared, 1);
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::OffensiveBurst { .. })
    ));

    // 3. 対照: 予定相手 B が停戦満了して開戦した場合は OffensiveBurst (100%) を適用する
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM diplomacy_truces WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    // C (3) は不可侵にして、必ず B (2) が開戦相手になるよう制御
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (?, 1, 3, 20, '2026')",
    )
    .bind(season_id)
    .execute(&state.pool)
    .await
    .unwrap();
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: cfg_gen2,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::TrucePrep {
                opponent_fid: 2,
                target_ap: 210,
                remaining_ticks: 1,
            },
        );
    }
    let rep_truce_match = run_step(&state).await.unwrap();
    assert_eq!(rep_truce_match.strategy.wars_declared, 1);
    assert!(matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::OffensiveBurst { .. })
    ));
    let reserve_match: i64 = sqlx::query_scalar("SELECT auto_paint_reserve_ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(reserve_match, 0);
}

#[tokio::test]
async fn war_declaration_uses_live_ap_config_target_not_cached_plan_target() {
    let state = setup_small_adjacent_factions(&[(1, "攻撃A", 1000, 250), (2, "防衛B", 1000, 250)]).await;
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();

    // 補充 10..50 (平均30) → 攻撃型目標 240 の計画を保持したまま、補充 100..100 (新目標 800) へ変更
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 100;
        ap.refill_max = 100;
        ap.max_ap = 10_000;
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 81,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen.clone(),
            config_generation: cfg_gen,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240, // 旧目標
                started_step: 0,
                deadline_step: 20,
            },
        );
    }

    // 勢力2 の AP を 0 にし、勢力1 が準備枠(1)を占めている間は勢力2 側からの通常宣戦も防ぐ
    sqlx::query("UPDATE users SET ap = 0 WHERE id = 2")
        .execute(&state.pool)
        .await
        .unwrap();

    // 平均 AP 250 では旧目標 240 は満たすが新目標 800 未達なので開戦しない
    let rep_wait = run_step(&state).await.unwrap();
    assert_eq!(rep_wait.strategy.wars_declared, 0);
    assert_eq!(rep_wait.strategy.invasion_preps_launched, 0);

    // 800 達成時に計画宣戦が成立する
    sqlx::query("UPDATE users SET ap = 800 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let rep_go = run_step(&state).await.unwrap();
    assert_eq!(rep_go.strategy.wars_declared, 1);
    assert_eq!(rep_go.strategy.invasion_preps_launched, 1);

    // 引下げ方向: 新目標 80 に対して平均 AP 100・旧目標 240 でも不要に待機せず開戦する
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET ap = 100 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 10;
        ap.refill_max = 10;
        ap.max_ap = 10_000;
    }
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: cfg_gen,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240, // 旧目標
                started_step: 1,
                deadline_step: 20,
            },
        );
    }
    let rep_low = run_step(&state).await.unwrap();
    assert_eq!(rep_low.strategy.wars_declared, 1);
    assert_eq!(rep_low.strategy.invasion_preps_launched, 1);
}

#[tokio::test]
async fn diplomacy_interval_zero_disables_invasion_prep_and_long_interval_reaches_next_diplomacy() {
    let state = setup_small_adjacent_factions(&[(1, "攻撃A", 1000, 20), (2, "防衛B", 1000, 20)]).await;
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();

    // 1. diplomacy_interval_steps = 0 (外交無効) では侵攻準備を開始・維持せず防衛備蓄のみ維持
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 91,
            war_declare_prob: 1.0,
            diplomacy_interval_steps: 0,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    assert_eq!(state.debug_bot.lock().config.diplomacy_interval_steps, 0);
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
    }
    let rep_zero = run_step(&state).await.unwrap();
    assert!(!rep_zero.diplomacy_ran);
    assert_eq!(rep_zero.strategy.invasion_preps_started, 0);
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::PreparingInvasion { .. })
    ));
    assert!(matches!(
        state.debug_bot.lock().ap_plans.get(&2),
        Some(FactionApPlan::DefenseReserve { .. })
    ));

    // 2. 長い外交間隔 (50) では外交直後の計画が次の外交機会 (step=100) まで有効
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 92,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 50,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Defensive);
        rt.step_count = 49; // 次は step=50 (外交 step)
    }
    let rep_50 = run_step(&state).await.unwrap();
    assert!(rep_50.diplomacy_ran);
    assert_eq!(rep_50.step, 50);
    let (prep_fid, target_fid, target_ap, deadline_step) = {
        let rt = state.debug_bot.lock();
        rt.ap_plans
            .iter()
            .find_map(|(&fid, plan)| match *plan {
                FactionApPlan::PreparingInvasion {
                    target_fid,
                    target_ap,
                    deadline_step,
                    ..
                } => Some((fid, target_fid, target_ap, deadline_step)),
                _ => None,
            })
            .expect("step=50 の低AP宣戦候補は PreparingInvasion に入るべき")
    };
    assert_ne!(prep_fid, target_fid);
    assert!(
        deadline_step >= 100,
        "期限は最低限次の外交機会(100)を含むべき: deadline={deadline_step}"
    );

    // AP を達成し step=100 の外交機会へ進めると計画宣戦が成立する
    sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
        .bind(target_ap)
        .bind(prep_fid)
        .execute(&state.pool)
        .await
        .unwrap();
    let cfg_gen = state.debug_bot.lock().config_generation;
    {
        let mut rt = state.debug_bot.lock();
        rt.step_count = 99;
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: cfg_gen,
        });
    }
    let rep_100 = run_step(&state).await.unwrap();
    assert!(rep_100.diplomacy_ran);
    assert_eq!(rep_100.step, 100);
    assert_eq!(rep_100.strategy.invasion_preps_launched, 1);
    assert_eq!(rep_100.strategy.wars_declared, 1);
}

#[tokio::test]
async fn low_ap_war_fallback_to_prep_respects_concurrent_cap() {
    // 2勢力 (上限1): A->B 準備中に B->A の低AP通常宣戦候補が選ばれても2件にならない
    let state2 = setup_small_adjacent_factions(&[(1, "A", 1000, 20), (2, "B", 1000, 20)]).await;
    let season2 = state2.current_season_id();
    let gen2 = state2
        .current_entity_generation_in_executor(&mut *state2.pool.acquire().await.unwrap())
        .await
        .unwrap();
    update_config(
        &state2,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 101,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen2 = state2.debug_bot.lock().config_generation;
    {
        let mut rt = state2.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Defensive);
        rt.personalities.insert(2, BotPersonality::Aggressive);
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id: season2,
            entity_generation: gen2,
            config_generation: cfg_gen2,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 270,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }
    let _rep = run_step(&state2).await.unwrap();
    let prep_cnt2 = state2
        .debug_bot
        .lock()
        .ap_plans
        .values()
        .filter(|p| matches!(p, FactionApPlan::PreparingInvasion { .. }))
        .count();
    assert_eq!(prep_cnt2, 1, "2勢力での同時侵攻準備は上限1を超えない");
    assert!(
        state2.debug_bot.lock().ap_plans.get(&2).is_none(),
        "同格隣接かつ中核脅威のない Aggressive 勢力は平時の過剰温存に入らない"
    );

    // 4勢力 (上限2): 2件有効準備中は増えず、1件失効後は枠が空いて登録できる
    let state4 = setup_small_adjacent_factions(&[
        (1, "A", 1000, 20),
        (2, "B", 1000, 20),
        (3, "C", 1000, 20),
        (4, "D", 1000, 20),
    ])
    .await;
    let season4 = state4.current_season_id();
    let gen4 = state4
        .current_entity_generation_in_executor(&mut *state4.pool.acquire().await.unwrap())
        .await
        .unwrap();
    update_config(
        &state4,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 102,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let cfg_gen4 = state4.debug_bot.lock().config_generation;
    {
        let mut rt = state4.debug_bot.lock();
        for fid in 1..=4 {
            rt.personalities.insert(fid, BotPersonality::Aggressive);
        }
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id: season4,
            entity_generation: gen4.clone(),
            config_generation: cfg_gen4,
        });
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
        rt.ap_plans.insert(
            3,
            FactionApPlan::PreparingInvasion {
                target_fid: 4,
                target_ap: 240,
                started_step: 0,
                deadline_step: 20,
            },
        );
    }
    let _ = run_step(&state4).await.unwrap();
    let prep_cnt4 = state4
        .debug_bot
        .lock()
        .ap_plans
        .values()
        .filter(|p| matches!(p, FactionApPlan::PreparingInvasion { .. }))
        .count();
    assert_eq!(prep_cnt4, 2, "4勢力での同時侵攻準備は上限2を超えない");

    // 1件の期限切れで枠が空く
    {
        let mut rt = state4.debug_bot.lock();
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 1, // 次は step=2 で失効
            },
        );
        rt.ap_plan_scope = Some(profile::ApPlanScope {
            season_id: season4,
            entity_generation: gen4,
            config_generation: cfg_gen4,
        });
    }
    let _ = run_step(&state4).await.unwrap();
    let prep_cnt4_after = state4
        .debug_bot
        .lock()
        .ap_plans
        .values()
        .filter(|p| matches!(p, FactionApPlan::PreparingInvasion { .. }))
        .count();
    assert!(prep_cnt4_after <= 2);
}

#[tokio::test]
async fn peace_tactical_zero_actions_skips_full_board_economy_computation() {
    let state = setup_small_adjacent_factions(&[(1, "A", 1000, 100), (2, "B", 1000, 100)]).await;

    // 1. 平時 Tactical・max_tactical_actions_per_step=0 では経済集計を呼ばない (0回)
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 111,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    let (_rep0, econ_count0) =
        run_step_checked_inner(&state, &DebugBotStepRequest::default(), None)
            .await
            .unwrap();
    assert_eq!(econ_count0, 0, "不要な全盤面経済集計を行ってはならない");

    // 2. 対照: max_tactical_actions_per_step > 0 では1回計算して再利用する
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 112,
            max_tactical_actions_per_step: 5,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    let (_rep1, econ_count1) =
        run_step_checked_inner(&state, &DebugBotStepRequest::default(), None)
            .await
            .unwrap();
    assert_eq!(econ_count1, 1);
}

#[tokio::test]
async fn peace_auto_paint_uses_lower_reserve_when_economy_has_headroom_and_unclaimed() {
    // 勢力1: 黒字・未占領地あり (Aggressive) -> 温存0 AP で拡張
    // 勢力2: 赤字・未占領地あり (Expansionist) -> 維持費悪化を抑えて 温存50 AP
    // 勢力3: 黒字・未占領地なし（周囲を海で囲む）(Opportunist) -> 温存25 AP
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 100usize;
    let h = 100usize;
    let mut terrain = vec![1u8; w * h];
    // 勢力3 の島 (x=40..43, y=40..43) の外周を海にする
    for y in 39..=43 {
        for x in 39..=43 {
            if !(40..43).contains(&x) || !(40..43).contains(&y) {
                terrain[y * w + x] = 0;
            }
        }
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    for (fid, x0, y0) in [(1u16, 2usize, 2usize), (2u16, 20usize, 2usize), (3u16, 40usize, 40usize)] {
        for y in y0..(y0 + 3) {
            for x in x0..(x0 + 3) {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = fid;
                board.cells[idx].color_id = fid as u8;
                board.cell_development[idx] = 1;
            }
        }
        let cidx = board.idx(x0 + 1, y0 + 1);
        board.cells[cidx].set_core(true);
    }

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name, pts) in [(1i64, "黒字拡張A", 10_000i64), (2i64, "赤字抑制B", -50i64), (3i64, "孤島黒字C", 10_000i64)] {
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
             VALUES (?, ?, 'h', 100, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 201,
            max_tactical_actions_per_step: 1,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Aggressive);
        rt.personalities.insert(2, BotPersonality::Expansionist);
        rt.personalities.insert(3, BotPersonality::Opportunist);
    }

    run_step(&state).await.expect("peace expansion step should succeed");

    let (m1, r1): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((m1.as_str(), r1), ("reserve", 0));

    let (m2, r2): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 2",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((m2.as_str(), r2), ("reserve", 50));

    let (m3, r3): (String, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_reserve_ap FROM users WHERE id = 3",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!((m3.as_str(), r3), ("reserve", 25));
}

#[test]
fn economic_headroom_boosts_coastal_expansion_and_skips_deficit_factions() {
    // y=0 は海、y=1 に空き沿岸マスを多数配置し、勢力1(黒字余裕)と勢力2(赤字)をそれぞれ隣接させる
    let w = 100usize;
    let h = 100usize;
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    for x in 0..45 {
        let idx = board.idx(x, 2);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 1;
    }
    for x in 55..100 {
        let idx = board.idx(x, 2);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 2;
    }
    let summary = strategy::BoardSummary::from_board(&board);
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 100,
            upkeep: 20,
            tribute_delta: 0,
            net: 80,
        },
    );
    economy_by_fid.insert(
        2u16,
        crate::board::FactionEconomySnapshot {
            income: 10,
            upkeep: 50,
            tribute_delta: 0,
            net: -40,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1u16, 1000);
    faction_points.insert(2u16, -20);
    let cost_cfg = state_cost_cfg_default();
    let econ_ctx = tactics::TacticalEconomyContext {
        max_development: 5,
        cost_cfg: &cost_cfg,
        economy_by_fid: &economy_by_fid,
        faction_points: &faction_points,
        max_actor_ap_by_fid: None,
        reserve_ap_by_fid: None,
    };
    let mut personalities = HashMap::new();
    personalities.insert(1i64, BotPersonality::Aggressive);
    personalities.insert(2i64, BotPersonality::Expansionist);
    let mut rng = profile::BotRng::new(7);
    let (cands, _) = tactics::collect_tactical_candidates_with_economy(
        &board,
        &summary,
        &HashSet::new(),
        &HashMap::new(),
        5,
        &personalities,
        Some(&econ_ctx),
        &mut rng,
        Instant::now() + std::time::Duration::from_secs(5),
        200,
    );
    let coastal: Vec<_> = cands
        .iter()
        .filter(|c| matches!(c.reason, tactics::TacticalReason::CoastalLanding))
        .collect();
    assert!(!coastal.is_empty(), "経済余裕勢力の沿岸拡張候補が生成されるべき");
    assert!(
        coastal.iter().all(|c| c.fid == 1),
        "赤字勢力は沿岸拡張候補から除外されるべき"
    );
    assert!(
        coastal.iter().all(|c| c.score == 280),
        "経済余裕勢力は基礎220+経済ボーナス60=280となるべき"
    );
}

#[tokio::test]
async fn wartime_auto_paint_keeps_one_default_expander_when_unclaimed_and_healthy() {
    let state = setup_two_faction_with_members(500, 500).await;
    for uid in [10i64, 11i64] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 500, 1, 1, '2026')",
        )
        .bind(uid)
        .bind(format!("u{uid}"))
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (1, ?, 0, '2026', 0, 0)",
        )
        .bind(uid)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let mut summary = strategy::BoardSummary::default();
    summary.width = 100;
    summary.height = 100;
    summary.territory.insert(1, 20);
    summary.territory.insert(2, 20);
    summary.adjacent_factions.entry(1).or_default().insert(2);
    summary.adjacent_factions.entry(2).or_default().insert(1);
    summary.has_unclaimed_neighbor.insert(1);

    let mut personalities = HashMap::new();
    personalities.insert(1i64, BotPersonality::Expansionist);
    personalities.insert(2i64, BotPersonality::Expansionist);
    let mut active_wars = HashSet::new();
    active_wars.insert((1i64, 2i64));
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 50,
            upkeep: 10,
            tribute_delta: 0,
            net: 40,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1i64, 100);
    let online = HashSet::new();
    let subjects_of = HashMap::new();
    let ap_plans = HashMap::new();

    // ケースA: 空き地隣接あり・非中核危機・黒字・攻撃役3人 -> 1人だけ default、2人は invade
    let mut conn = state.pool.acquire().await.unwrap();
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        1,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let rows_a: Vec<(String, i64)> = sqlx::query_as(
        "SELECT auto_paint_strategy, auto_paint_strategy_faction_id FROM users WHERE faction_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(rows_a.iter().filter(|(s, _)| s == "default").count(), 1);
    assert_eq!(
        rows_a
            .iter()
            .filter(|(s, fid)| s == "invade" && *fid == 2)
            .count(),
        2
    );

    // ケースB: 赤字勢力では default 拡張役を残さない
    faction_points.insert(1i64, -10);
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        2,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let rows_b: Vec<String> =
        sqlx::query_scalar("SELECT auto_paint_strategy FROM users WHERE faction_id = 1 ORDER BY id ASC")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    assert_eq!(rows_b.iter().filter(|s| s.as_str() == "default").count(), 0);
    assert!(rows_b.iter().all(|s| s == "invade"));

    // ケースC: 黒字でも自国中核が危機なら default 拡張役を残さない
    faction_points.insert(1i64, 100);
    summary.core_threatened_by.entry(1).or_default().insert(2);
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        3,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let rows_c: Vec<String> =
        sqlx::query_scalar("SELECT auto_paint_strategy FROM users WHERE faction_id = 1 ORDER BY id ASC")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    assert_eq!(rows_c.iter().filter(|s| s.as_str() == "default").count(), 0);
}

#[test]
fn unclaimed_neighbor_reduces_invasion_prep_start_rate() {
    let mut base_summary = strategy::BoardSummary::default();
    base_summary.territory.insert(1, 20);
    base_summary.territory.insert(2, 10);
    base_summary.adjacent_factions.entry(1).or_default().insert(2);
    base_summary.adjacent_factions.entry(2).or_default().insert(1);

    let mut unclaimed_summary = strategy::BoardSummary::default();
    unclaimed_summary.territory.insert(1, 20);
    unclaimed_summary.territory.insert(2, 10);
    unclaimed_summary.adjacent_factions.entry(1).or_default().insert(2);
    unclaimed_summary.adjacent_factions.entry(2).or_default().insert(1);
    unclaimed_summary.has_unclaimed_neighbor.insert(1);

    let active_wars = HashSet::new();
    let truce_remaining = HashMap::new();
    let alliance_of = HashMap::new();
    let alliance_members = BTreeMap::new();
    let suzerain_of = HashMap::new();
    let protected_fids = HashSet::new();
    let human_fids = HashSet::new();
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 100,
            upkeep: 20,
            tribute_delta: 0,
            net: 80,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1i64, 500);
    let mut faction_ap_stats = HashMap::new();
    faction_ap_stats.insert(
        1i64,
        strategy::FactionApStats {
            member_count: 1,
            total_ap: 100,
            avg_ap: 100,
            max_ap: 100,
            min_ap: 100,
        },
    );
    let ap_scale = ApScale::from_bounds(10_000, 10, 50);
    let rules = crate::board::GameRulesConfig::default();
    let config = profile::DebugBotConfig {
        mode: profile::DebugBotMode::Full,
        war_declare_prob: 0.20, // chaos 相当
        diplomacy_interval_steps: 5,
        ..Default::default()
    };
    let mut personalities = HashMap::new();
    personalities.insert(1i64, BotPersonality::Expansionist);
    personalities.insert(2i64, BotPersonality::Defensive);

    let run_trials = |summary: &strategy::BoardSummary| -> usize {
        let mut started = 0usize;
        for seed in 0..200u64 {
            let mut ap_plans = HashMap::new();
            let mut rng = profile::BotRng::new(seed);
            let mut report = strategy::StrategyStepReport::default();
            strategy::refresh_faction_ap_plans(
                &strategy::ApPlanRefreshInput {
                    step: 1,
                    summary,
                    active_wars: &active_wars,
                    truce_remaining: &truce_remaining,
                    alliance_of: &alliance_of,
                    alliance_members: &alliance_members,
                    suzerain_of: &suzerain_of,
                    protected_fids: &protected_fids,
                    human_fids: &human_fids,
                    economy_by_fid: Some(&economy_by_fid),
                    faction_points: &faction_points,
                    faction_ap_stats: &faction_ap_stats,
                    ap_scale: &ap_scale,
                    rules: &rules,
                    config: &config,
                    personalities: &personalities,
                },
                &mut ap_plans,
                &mut rng,
                &mut report,
            );
            if matches!(ap_plans.get(&1), Some(FactionApPlan::PreparingInvasion { .. })) {
                started += 1;
            }
        }
        started
    };

    let without_unclaimed = run_trials(&base_summary);
    let with_unclaimed = run_trials(&unclaimed_summary);
    assert!(
        with_unclaimed < without_unclaimed,
        "空き地隣接ありの方が侵攻準備開始率が低くなるべき (with={with_unclaimed}, without={without_unclaimed})"
    );
}

#[tokio::test]
async fn remote_war_without_adjacent_enemy_prioritizes_unclaimed_even_solo() {
    let state = setup_two_faction_with_members(500, 500).await;
    let mut summary = strategy::BoardSummary::default();
    summary.width = 100;
    summary.height = 100;
    summary.territory.insert(1, 20);
    summary.territory.insert(2, 20);
    summary.territory.insert(3, 10);
    // 敵(2)と隣接せず、空き地のみ隣接している（同盟参戦の後方勢力相当）
    summary.has_unclaimed_neighbor.insert(1);

    let mut personalities = HashMap::new();
    personalities.insert(1i64, BotPersonality::Aggressive);
    personalities.insert(2i64, BotPersonality::Expansionist);
    let mut active_wars = HashSet::new();
    active_wars.insert((1i64, 2i64));
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 50,
            upkeep: 10,
            tribute_delta: 0,
            net: 40,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1i64, 100);
    let online = HashSet::new();
    let mut subjects_of: HashMap<i64, Vec<i64>> = HashMap::new();
    let ap_plans = HashMap::new();

    let mut conn = state.pool.acquire().await.unwrap();
    // ケースA: 1人勢力・敵非隣接・空き地あり・黒字 -> default（空き地確保優先）
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        1,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let strat_a: String =
        sqlx::query_scalar("SELECT auto_paint_strategy FROM users WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(strat_a, "default");

    // ケースB: 保護国(3)の中核が敵(2)に脅かされている場合は invade で援護優先
    subjects_of.insert(1, vec![3]);
    summary.core_threatened_by.entry(3).or_default().insert(2);
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        2,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let strat_b: String =
        sqlx::query_scalar("SELECT auto_paint_strategy FROM users WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(strat_b, "invade");

    // ケースC: 保護国危機を解除して敵(2)と隣接させた場合は 1人勢力なので invade
    subjects_of.clear();
    summary.core_threatened_by.clear();
    summary.adjacent_factions.entry(1).or_default().insert(2);
    strategy::apply_auto_paint_strategy_updates(
        &mut conn,
        3,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of,
        &ap_plans,
        Some(&economy_by_fid),
        &faction_points,
        &online,
        10_000,
    )
    .await
    .unwrap();
    let strat_c: String =
        sqlx::query_scalar("SELECT auto_paint_strategy FROM users WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(strat_c, "invade");
}

#[test]
fn board_summary_detects_core_cluster_unclaimed_neighbor() {
    // CHUNK_SIZE の倍数である 100x100 盤面を初期状態（海）から構築
    let mut board = Board::from_terrain(100, 100, &vec![0u8; 10_000]);

    // 勢力1: (1,1) 中核、(2,1) 領土、(3,1) 未占領陸地 -> 中核クラスタが空き地に隣接
    for (x, y, fid, core) in [
        (1usize, 1usize, 1u16, true),
        (2, 1, 1, false),
        (3, 1, 0, false),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain |= 0x01;
        board.cells[idx].faction_id = fid;
        board.cells[idx].set_core(core);
    }

    // 勢力2: (1,4) 中核は周囲が海で空き地なし、(6,4)-(7,4) 飛地が未占領陸地 (8,4) に隣接
    for (x, y, fid, core) in [
        (1usize, 4usize, 2u16, true),
        (6, 4, 2, false),
        (7, 4, 2, false),
        (8, 4, 0, false),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain |= 0x01;
        board.cells[idx].faction_id = fid;
        board.cells[idx].set_core(core);
    }

    // 勢力3: 中核2つ。1つめ (1,7) は海で孤立、2つめ (5,7) は未占領陸地 (6,7) に隣接
    for (x, y, fid, core) in [
        (1usize, 7usize, 3u16, true),
        (5, 7, 3, true),
        (6, 7, 0, false),
    ] {
        let idx = board.idx(x, y);
        board.cells[idx].terrain |= 0x01;
        board.cells[idx].faction_id = fid;
        board.cells[idx].set_core(core);
    }

    let summary = strategy::BoardSummary::from_board(&board);
    assert!(summary.has_unclaimed_neighbor.contains(&1));
    assert!(summary.has_core_cluster_unclaimed_neighbor.contains(&1));
    assert!(!summary.can_declare_war_by_core_cluster(1));

    // 勢力2は飛地のみ空き地に接しているため、中核クラスタ基準では開戦可能
    assert!(summary.has_unclaimed_neighbor.contains(&2));
    assert!(!summary.has_core_cluster_unclaimed_neighbor.contains(&2));
    assert!(summary.can_declare_war_by_core_cluster(2));

    // 勢力3は2つめの中核クラスタが空き地に接しているため開戦不可
    assert!(summary.has_unclaimed_neighbor.contains(&3));
    assert!(summary.has_core_cluster_unclaimed_neighbor.contains(&3));
    assert!(!summary.can_declare_war_by_core_cluster(3));
}

#[test]
fn core_cluster_unclaimed_blocks_invasion_prep_for_all_profiles() {
    let mut blocked_summary = strategy::BoardSummary::default();
    blocked_summary.territory.insert(1, 30);
    blocked_summary.territory.insert(2, 10);
    blocked_summary.adjacent_factions.entry(1).or_default().insert(2);
    blocked_summary.adjacent_factions.entry(2).or_default().insert(1);
    blocked_summary.has_unclaimed_neighbor.insert(1);
    blocked_summary
        .has_core_cluster_unclaimed_neighbor
        .insert(1);

    let active_wars = HashSet::new();
    let truce_remaining = HashMap::new();
    let alliance_of = HashMap::new();
    let alliance_members = BTreeMap::new();
    let suzerain_of = HashMap::new();
    let protected_fids = HashSet::new();
    let human_fids = HashSet::new();
    let mut economy_by_fid = HashMap::new();
    economy_by_fid.insert(
        1u16,
        crate::board::FactionEconomySnapshot {
            income: 100,
            upkeep: 20,
            tribute_delta: 0,
            net: 80,
        },
    );
    let mut faction_points = HashMap::new();
    faction_points.insert(1i64, 500);
    let mut faction_ap_stats = HashMap::new();
    faction_ap_stats.insert(
        1i64,
        strategy::FactionApStats {
            member_count: 1,
            total_ap: 100,
            avg_ap: 100,
            max_ap: 100,
            min_ap: 100,
        },
    );
    let ap_scale = ApScale::from_bounds(10_000, 10, 50);
    let rules = crate::board::GameRulesConfig::default();
    let config = profile::DebugBotConfig {
        mode: profile::DebugBotMode::Full,
        war_declare_prob: 1.0,
        diplomacy_interval_steps: 5,
        ..Default::default()
    };

    for personality in [
        BotPersonality::Expansionist,
        BotPersonality::Aggressive,
        BotPersonality::Defensive,
        BotPersonality::Opportunist,
    ] {
        let mut personalities = HashMap::new();
        personalities.insert(1i64, personality);
        personalities.insert(2i64, BotPersonality::Defensive);

        // 既存 PreparingInvasion も解除され、新規開始もしない
        let mut ap_plans = HashMap::new();
        ap_plans.insert(
            1i64,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 150,
                started_step: 0,
                deadline_step: 20,
            },
        );
        for seed in 0..20u64 {
            let mut rng = profile::BotRng::new(seed);
            let mut report = strategy::StrategyStepReport::default();
            strategy::refresh_faction_ap_plans(
                &strategy::ApPlanRefreshInput {
                    step: 1,
                    summary: &blocked_summary,
                    active_wars: &active_wars,
                    truce_remaining: &truce_remaining,
                    alliance_of: &alliance_of,
                    alliance_members: &alliance_members,
                    suzerain_of: &suzerain_of,
                    protected_fids: &protected_fids,
                    human_fids: &human_fids,
                    economy_by_fid: Some(&economy_by_fid),
                    faction_points: &faction_points,
                    faction_ap_stats: &faction_ap_stats,
                    ap_scale: &ap_scale,
                    rules: &rules,
                    config: &config,
                    personalities: &personalities,
                },
                &mut ap_plans,
                &mut rng,
                &mut report,
            );
            assert_eq!(
                report.invasion_preps_started, 0,
                "{personality:?} should not start invasion prep while core cluster has unclaimed neighbor"
            );
            assert!(
                !matches!(
                    ap_plans.get(&1),
                    Some(FactionApPlan::PreparingInvasion { .. })
                ),
                "{personality:?} should drop PreparingInvasion while core cluster has unclaimed neighbor"
            );
        }
    }
}

#[tokio::test]
async fn auto_ap_charge_owns_bot_purchases_even_without_cooldown() {
    for (enabled, points, cooldown, bot_count, balance, ap, logs) in [
        (true, 800, 0, 0, 800, 20, 0),
        (true, 900, 3, 0, 500, 120, 1),
        (true, 1400, 0, 0, 1000, 120, 1),
        (false, 800, 3, 1, 400, 120, 1),
    ] {
        let state = setup_two_faction_with_members(10, 10).await;
        *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
        *state.tick_catchup_min_minute.write() = Some(i64::MAX);
        {
            let mut rules = state.game_rules.write();
            rules.point_ap_distribution_cost = 400;
            rules.point_ap_distribution_ticks = 10;
            rules.point_ap_grant_cooldown_ticks = cooldown;
            rules.point_settlement_interval_ticks = 100;
            let mut cfg = state.ap_config.write();
            cfg.refill_min = 10;
            cfg.refill_max = 10;
            cfg.max_ap = 1000;
            cfg.endgame_ap_multiplier = 1.0;
        }
        sqlx::query("UPDATE users SET auto_paint_enabled=0").execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE factions SET points=0").execute(&state.pool).await.unwrap();
        sqlx::query("UPDATE factions SET auto_ap_charge=?,auto_ap_reserve=500,points=? WHERE id=1")
            .bind(enabled).bind(points).execute(&state.pool).await.unwrap();
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        }
        state.execute_manual_tick().await.unwrap();
        update_config(&state, DebugBotConfig {
            mode: DebugBotMode::Tactical, seed: 3, max_tactical_actions_per_step: 0,
            step_budget_ms: 1000, ..Default::default()
        });
        let report = run_step(&state).await.unwrap();
        assert_eq!(report.strategy.ap_refills_triggered, bot_count);
        let row: (i64,i64,i64,i64,i64) = sqlx::query_as(
            "SELECT points,ap_grant_cooldown_ticks,(SELECT ap FROM users WHERE id=1),
             (SELECT count(*) FROM player_logs WHERE summary LIKE '%APチャージ%'),
             (SELECT count(*) FROM user_notifications WHERE title='APチャージ') FROM factions WHERE id=1",
        ).fetch_one(&state.pool).await.unwrap();
        assert_eq!(row, (balance, i64::from(cooldown), ap, logs, logs));
    }
}

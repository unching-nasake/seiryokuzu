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

#[test]
fn ap_scale_adapts_to_default_and_low_max_ap() {
    // デフォルト: max_ap=10_000, refill=10..50 (avg=30)
    let default_scale = ApScale::from_bounds(10_000, 10, 50);
    assert_eq!(default_scale.avg_refill, 30);
    assert_eq!(default_scale.min_immediate_war_ap(), 60);
    assert_eq!(default_scale.invasion_target_ap(BotPersonality::Aggressive), 240);
    assert_eq!(default_scale.invasion_target_ap(BotPersonality::Opportunist), 180);
    assert_eq!(default_scale.truce_prep_target_ap(BotPersonality::Aggressive, true), 210);
    assert_eq!(default_scale.truce_prep_target_ap(BotPersonality::Defensive, false), 180);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Defensive, false), 150);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Expansionist, true), 120);
    assert_eq!(default_scale.defense_reserve_target_ap(BotPersonality::Aggressive, false), 60);

    // 低上限: max_ap=100, refill=10..30 (avg=20)
    let low_scale = ApScale::from_bounds(100, 10, 30);
    assert_eq!(low_scale.avg_refill, 20);
    assert_eq!(low_scale.min_immediate_war_ap(), 30);
    assert_eq!(low_scale.invasion_target_ap(BotPersonality::Aggressive), 80);
    assert_eq!(low_scale.truce_prep_target_ap(BotPersonality::Aggressive, true), 75);
    assert_eq!(low_scale.truce_prep_target_ap(BotPersonality::Defensive, false), 65);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Defensive, false), 55);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Expansionist, true), 45);
    assert_eq!(low_scale.defense_reserve_target_ap(BotPersonality::Aggressive, false), 25);
}

#[tokio::test]
async fn invasion_prep_reserves_ap_and_launches_war_with_burst_when_ready() {
    // 勢力1 (Aggressive, 低 AP=20) と勢力2 (Defensive, 低 AP=20)
    // 決算黒字 (net > 0) になるよう、隣接する小領土 (各 3x3、中核1マス) に整える
    let state = setup_two_faction_with_members(20, 20).await;
    {
        let mut board = state.board.write();
        for cell in &mut board.cells {
            cell.faction_id = 0;
            cell.color_id = 0;
            cell.set_core(false);
        }
        for y in 49..52 {
            for x in 47..50 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                board.cell_development[idx] = 1;
            }
            for x in 50..53 {
                let idx = board.idx(x, y);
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

    // 3 ステップ目: AP が目標値に達すると計画宣戦を実行し OffensiveBurst (100% ratio) に切り替わる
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
    let (mode3, pct3, reserve3): (String, i64, i64) = sqlx::query_as(
        "SELECT auto_paint_ap_mode, auto_paint_pct, auto_paint_reserve_ap FROM users WHERE id = ?",
    )
    .bind(prep_fid)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(mode3, "ratio");
    assert_eq!(pct3, 100);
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
    assert_eq!(u3_mode, "ratio");
    assert_eq!(u3_res, 0);

    // 勢力1と2が開戦すると即座に reserve が解除され ratio に戻る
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
    assert_eq!(u1_mode_war, "ratio");
    assert_eq!(u1_res_war, 0);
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

    // 2. PreparingInvasion 対象が同盟化または期限切れになると自動解除される
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 1,
                deadline_step: 1, // 次ステップ (step=2) で期限切れ
            },
        );
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 52,
            war_declare_prob: 0.0,
            max_tactical_actions_per_step: 0,
            diplomacy_interval_steps: 10,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, BotPersonality::Expansionist);
        rt.personalities.insert(2, BotPersonality::Expansionist);
        rt.ap_plans.insert(
            1,
            FactionApPlan::PreparingInvasion {
                target_fid: 2,
                target_ap: 240,
                started_step: 0,
                deadline_step: 0, // step=1 で期限切れ
            },
        );
    }
    run_step(&state).await.expect("expired prep cancel step");
    assert!(!matches!(
        state.debug_bot.lock().ap_plans.get(&1),
        Some(FactionApPlan::PreparingInvasion { .. })
    ));

    // 同盟化による解除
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
    run_step(&state).await.expect("allied prep cancel step");
    assert!(
        !state.debug_bot.lock().ap_plans.contains_key(&1),
        "同盟化後は PreparingInvasion が解除され DefenseReserve にもならない"
    );

    // 3. TX 失敗時に state.debug_bot.lock().ap_plans が変更されない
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
    let expected_plan = FactionApPlan::DefenseReserve { target_ap: 150 };
    {
        let mut rt = state.debug_bot.lock();
        rt.ap_plans.clear();
        rt.ap_plans.insert(1, expected_plan);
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

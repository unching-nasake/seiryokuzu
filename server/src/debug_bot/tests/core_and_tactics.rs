use super::*;

#[tokio::test]
async fn frontline_reinforce_requires_current_joint_port_seat() {
    let state = setup_n_faction_state(3).await;
    // Aの内陸中核、飛び地P、Bの中核港、Pに接するC最後の中核。
    let mut terrain = vec![1; 10000];
    terrain[..100].fill(0);
    let mut board = Board::from_terrain(100, 100, &terrain);
    for (idx, id) in [(5050, 1), (110, 1), (180, 2), (111, 3)] {
        let cell = &mut board.cells[idx];
        cell.faction_id = id;
        cell.layers = 1;
        cell.color_id = id as u8;
        cell.set_core(idx != 110);
        board.mark_chunk_dirty(idx % 100, idx / 100);
    }
    assert!(board.has_any_core(1));
    // 中核開発は上限にして、前線補強以外のAP消費をなくす。
    state.game_rules.write().max_development = 1;
    *state.board.write() = board;
    let summary = strategy::BoardSummary::from_board(&state.board.read());
    let cfg = DebugBotConfig {
        mode: DebugBotMode::Tactical,
        max_tactical_actions_per_step: 1,
        step_budget_ms: 1000,
        ..Default::default()
    };
    for sql in [
        "UPDATE users SET ap=0 WHERE id<>1",
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'AB',1)",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id)
         VALUES(10,1,1,1),(20,1,1,2)",
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
         VALUES(1,1,3,'2026',1),(1,2,3,'2026',1)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         VALUES(1,1,'A',10,1,1),(1,2,'B',20,1,1),(1,3,'C',NULL,0,1)",
    ] {
        sqlx::query(sql).execute(&state.pool).await.unwrap();
    }
    let cases = [
        // 同盟を脱退した勢力2の港からは補給されない
        ("DELETE FROM alliance_members WHERE faction_id=2", false),
        // 同盟継続中は平時補給が有効なため、war_id/seat の不一致でも補強可能
        ("UPDATE diplomacy_wars SET war_id=2 WHERE faction_a=2", true),
        ("UPDATE war_members SET seat=99 WHERE fid=2", true),
        ("SELECT 1", true),
    ];
    for (idx, (change, valid)) in cases.into_iter().enumerate() {
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        sqlx::query(change).execute(&mut *tx).await.unwrap();
        let plan = tactics::run_tactical_step(
            &state, &mut tx, 1, &summary, &HashSet::from([(1, 3), (2, 3)]),
            &HashMap::new(), &HashMap::new(), &HashMap::from([(1, -1)]),
            &HashMap::new(), &HashSet::new(), &cfg, &HashMap::new(),
            &mut profile::BotRng::new(931),
        ).await.unwrap();
        assert!(!plan.report.budget_exhausted);
        assert_eq!(plan.report.frontline_reinforces, usize::from(valid));
        assert_eq!(plan.report.actions_applied, usize::from(valid));
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
            .fetch_one(&mut *tx).await.unwrap();
        if valid {
            assert_eq!(ap, 100 - i64::from(state.current_cost_config().reinforce_cost));
            assert_eq!(plan.updated_user_aps, [(1, ap)]);
            let (x, y, cell) = plan.cell_diffs[0];
            assert_eq!((x, y, cell.layers), (10, 1, 2));
            if idx + 1 == cases.len() {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
        } else {
            assert_eq!(ap, 100);
            assert!(plan.cell_diffs.is_empty());
            tx.rollback().await.unwrap();
        }
    }
}

#[tokio::test]
async fn debug_bot_strategy_updates_auto_paint_and_declares_war() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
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
        .bind(format!("u{}", fid))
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

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 42,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    let report = run_step(&state).await.expect("bot step should succeed");
    assert_eq!(report.mode, DebugBotMode::Full);
    assert_eq!(report.step, 1);
    assert_eq!(report.strategy.wars_declared, 1);
    assert!(report.strategy.strategy_updates >= 1);

    let war_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(war_count, 1);

    // 勢力1は中核が (4,5) で敵 (5,5) に隣接しているため defend、勢力2は invade または targeted に切り替わる
    let strategies: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, auto_paint_mode, auto_paint_strategy FROM users ORDER BY id",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(strategies[0].2, "defend");
    assert!(strategies[1].2 == "invade" || strategies[1].1 == "targeted");
    // 戦術層が中核防衛または前線攻撃を実行し、APが消費されていること
    assert!(report.tactical_actions >= 1);
    assert!(report.tactics.core_defenses >= 1);
}

#[tokio::test]
async fn debug_bot_bridge_supply_is_atomic_and_survives_reload() {
    let state = setup_test_state().await;
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(params.width, params.height, &vec![1; params.width * params.height]);
    let island = board.idx(12, 10);
    for x in 10..=12 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = if x == 11 { 2 } else { 1 };
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(x == 10);
    }
    let bridge = island - 1;
    let enemy = board.cells[bridge];
    let diffs = [(11,10,board.cells[island])];
    board.cell_encirclement.insert(island, crate::board::CellEncirclement {
        owner_faction_id: 1, ticks: 9,
    });
    let mut tx = db::begin_immediate(&state.pool).await.unwrap();
    db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement).await.unwrap();
    tx.commit().await.unwrap();
    let chunks = board.extract_chunks_bytes_with_diffs(&diffs);
    *state.board.write() = board;
    for fail in [true, false] {
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let sync = tactics::persist_tactical_supply(&state, &mut tx, 1, &diffs, true).await.unwrap();
        assert_eq!(sync.removed, vec![island]);
        db::save_chunks_in_tx(&mut tx, 1, &chunks).await.unwrap();
        if fail {
            assert!(sqlx::query("SELECT * FROM missing_bot_table").execute(&mut *tx).await.is_err());
            tx.rollback().await.unwrap();
        } else {
            tx.commit().await.unwrap();
            let mut board = state.board.write();
            board.apply_cell_diffs_in_place(&diffs);
            board.apply_supply_tick_sync_in_place(&sync);
        }
        let (mut loaded, _) = db::load_existing_board_only(&state.pool, 1).await.unwrap().unwrap();
        assert_eq!(loaded.cells[bridge].faction_id, if fail { 2 } else { 1 });
        assert_eq!(loaded.cells[bridge], state.board.read().cells[bridge]);
        assert_eq!(loaded.cell_encirclement.get(&island), state.board.read().cell_encirclement.get(&island));
        if fail {
            assert_eq!(loaded.cell_encirclement[&island].ticks, 9);
        } else {
            assert!(!loaded.cell_encirclement.contains_key(&island));
            loaded.apply_cell_diffs_in_place(&[(11,10,enemy)]);
            crate::tick::run_board_tick_step1(&mut loaded, 100, 10, 10, 10, 10,
                &HashSet::new(), &HashMap::new(), None);
            assert_eq!(loaded.cell_encirclement[&island].ticks, 1);
        }
    }
}

#[tokio::test]
async fn debug_bot_tactics_respects_max_actions_cap() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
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
             VALUES (?, ?, 'h', 500, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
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
            seed: 7,
            max_tactical_actions_per_step: 3,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    let report = run_step(&state).await.expect("tactical step should succeed");
    assert!(report.tactical_actions >= 1);
    assert!(report.tactical_actions <= 3);
}

#[tokio::test]
async fn debug_bot_db_failure_leaves_board_painter_ap_version_and_broadcast_unchanged() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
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
             VALUES (?, ?, 'h', 500, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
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

    // chunks への書き込みを意図的に失敗させるトリガを設置
    sqlx::query(
        "CREATE TRIGGER fail_chunks_write
         BEFORE INSERT ON chunks
         BEGIN
             SELECT RAISE(ABORT, 'injected chunk write failure');
         END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let before_cells = state.board.read().cells.clone();
    let before_painters = state.board.read().cell_painters.clone();
    let before_dirty = state.board.read().dirty_chunk_ids();
    let before_ver = state.snapshot_version.load(std::sync::atomic::Ordering::Acquire);
    let mut rx = state.broadcast_diff_tx.subscribe();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Tactical,
            seed: 7,
            max_tactical_actions_per_step: 5,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    let err = run_step(&state).await.expect_err("chunk save failure should return Err");
    assert!(err.contains("戦術ステップ失敗"), "unexpected error: {err}");

    let after_board = state.board.read();
    assert_eq!(after_board.cells, before_cells);
    assert_eq!(after_board.cell_painters, before_painters);
    assert_eq!(after_board.dirty_chunk_ids(), before_dirty);
    drop(after_board);
    assert_eq!(state.snapshot_version.load(std::sync::atomic::Ordering::Acquire), before_ver);
    assert!(rx.try_recv().is_err(), "失敗時に差分配信してはならない");

    let aps: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id, ap FROM users ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(aps, vec![(1, 500), (2, 500)]);

    let caps: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(caps, vec![(0, 0)]);
    assert_eq!(state.debug_bot.lock().step_count, 0, "失敗時に step_count を進めてはならない");
}

#[tokio::test]
async fn debug_bot_step_rejects_frozen_phase_and_stale_generation_or_season_without_mutation() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    let cur_gen = state
        .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
        .await
        .unwrap();
    let cur_tick = state.tick_number_at(chrono::Utc::now());

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 9,
            war_declare_prob: 1.0,
            diplomacy_interval_steps: 1,
            ..Default::default()
        },
    );

    // 1. 準備フェーズでは 409 相当 Conflict で拒否し、step_count を進めない
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Preparation);
    let err = run_step_checked(
        &state,
        &DebugBotStepRequest {
            expected_season_id: Some(season_id),
            entity_generation: Some(cur_gen.clone()),
            expected_tick_number: Some(cur_tick),
            ..Default::default()
        },
    )
    .await
    .expect_err("preparation phase must be rejected");
    assert!(matches!(err, DebugBotStepError::Conflict(_)));
    assert_eq!(state.debug_bot.lock().step_count, 0);

    // 2. 凍結フェーズも拒否
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Frozen);
    let err = run_step_checked(
        &state,
        &DebugBotStepRequest {
            expected_season_id: Some(season_id),
            entity_generation: Some(cur_gen.clone()),
            expected_tick_number: Some(cur_tick),
            ..Default::default()
        },
    )
    .await
    .expect_err("frozen phase must be rejected");
    assert!(matches!(err, DebugBotStepError::Conflict(_)));
    assert_eq!(state.debug_bot.lock().step_count, 0);

    // 3. 開催中でも盤面世代 / シーズン / Tick 不一致は拒否
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    for req in [
        DebugBotStepRequest {
            expected_season_id: Some(season_id + 1),
            entity_generation: Some(cur_gen.clone()),
            expected_tick_number: Some(cur_tick),
            ..Default::default()
        },
        DebugBotStepRequest {
            expected_season_id: Some(season_id),
            entity_generation: Some("stale-gen".to_string()),
            expected_tick_number: Some(cur_tick),
            ..Default::default()
        },
        DebugBotStepRequest {
            expected_season_id: Some(season_id),
            entity_generation: Some(cur_gen),
            expected_tick_number: Some(cur_tick + 99),
            ..Default::default()
        },
    ] {
        let err = run_step_checked(&state, &req)
            .await
            .expect_err("mismatched request must be rejected");
        assert!(matches!(err, DebugBotStepError::Conflict(_)));
        assert_eq!(state.debug_bot.lock().step_count, 0);
    }
}

#[test]
fn debug_bot_tactical_collection_respects_candidate_cap_and_deadline() {
    // 300x300 の大盤面で中央に長い国境（多数の候補）を作る
    let w = 300usize;
    let h = 300usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..h {
        for x in 0..w {
            let cell = &mut board.cells[y * w + x];
            if x < w / 2 {
                cell.faction_id = 1;
                cell.color_id = 1;
                if x == 10 && y % 5 == 0 {
                    cell.set_core(true);
                }
            } else {
                cell.faction_id = 2;
                cell.color_id = 2;
                if x == w / 2 + 1 && y % 5 == 0 {
                    cell.set_core(true);
                }
            }
        }
    }
    let summary = BoardSummary::from_board(&board);
    let mut wars = HashSet::new();
    wars.insert((1i64, 2i64));
    let personalities = std::collections::HashMap::new();
    let mut rng = profile::BotRng::new(123);

    let empty_subjects = HashMap::new();
    // 件数上限 16 で打ち切られ、全セル走査 (90,000) より少なく終わること
    let (cands, stats) = tactics::collect_tactical_candidates_with_budget(
        &board,
        &summary,
        &wars,
        &empty_subjects,
        5,
        &personalities,
        &mut rng,
        Instant::now() + std::time::Duration::from_secs(5),
        16,
    );
    assert!(stats.truncated, "候補数上限で打ち切られるべき");
    assert!(cands.len() <= 16);
    assert!(
        stats.visited_cells < w * h,
        "全走査前に打ち切られるべき: visited={}",
        stats.visited_cells
    );

    // 期限切れ (過去時刻) を渡すと 0 セル訪問で即打ち切られること
    let (expired_cands, expired_stats) = tactics::collect_tactical_candidates_with_budget(
        &board,
        &summary,
        &wars,
        &empty_subjects,
        5,
        &personalities,
        &mut rng,
        Instant::now() - std::time::Duration::from_millis(1),
        100,
    );
    assert!(expired_stats.truncated);
    assert_eq!(expired_stats.visited_cells, 0);
    assert!(expired_cands.is_empty());
}

#[tokio::test]
async fn debug_bot_commit_syncs_ap_version_and_diplomacy_events() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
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
             VALUES (?, ?, 'h', 500, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{}", fid))
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }

    let mut ev_rx = state.broadcast_tx.subscribe();
    let before_ap_ver_1 = state.user_ap_sync_versions.get(&1).map(|v| *v).unwrap_or(0);
    let before_ap_ver_2 = state.user_ap_sync_versions.get(&2).map(|v| *v).unwrap_or(0);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 42,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 4,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );

    let report = run_step(&state).await.expect("bot step should succeed");
    assert_eq!(report.strategy.wars_declared, 1);
    assert!(report.tactical_actions >= 1);

    let after_ap_ver_1 = state.user_ap_sync_versions.get(&1).map(|v| *v).unwrap_or(0);
    let after_ap_ver_2 = state.user_ap_sync_versions.get(&2).map(|v| *v).unwrap_or(0);
    assert!(
        after_ap_ver_1 > before_ap_ver_1 || after_ap_ver_2 > before_ap_ver_2,
        "消費したユーザーの AP 版が更新されるべき"
    );

    let mut saw_campaign_changed = false;
    while let Ok(frame) = ev_rx.try_recv() {
        if String::from_utf8_lossy(&frame).contains("campaign_changed") {
            saw_campaign_changed = true;
        }
    }
    assert!(saw_campaign_changed, "外交変更後に campaign_changed が配信されるべき");
}

#[tokio::test]
async fn debug_bot_report_includes_non_core_cession_border_hints() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 100, ?, 1, '2026')",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 711,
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
    let rep = run_step(&state).await.expect("step should succeed");
    let hint_1_to_2 = rep
        .cession_hints
        .iter()
        .find(|h| h.from_fid == 1 && h.to_fid == 2)
        .expect("1 -> 2 の隣接割譲ヒントが返るべき");
    assert!(!hint_1_to_2.spans.is_empty());
    // (49, 50) は勢力1の中核なのでヒントに含まれないこと
    for &[y, x1, x2] in &hint_1_to_2.spans {
        assert!(!(y == 50 && x1 <= 49 && 49 <= x2), "中核セルを含んではならない");
    }
}

#[tokio::test]
async fn debug_bot_tactics_protectorate_defense_port_capture_and_reinforce() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100 盤面: y=0 を海にし、未占領陸地も配置する
    let w = 100usize;
    let h = 100usize;
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[x] = 0; // 北端は海
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    // 勢力1 (宗主国): x=1..8, y=1..12, 中核は (2, 10)（脅威なし）
    for y in 1..12 {
        for x in 1..8 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 1;
            c.color_id = 1;
            c.layers = 1;
        }
    }
    board.cells[10 * w + 2].set_core(true);
    // 勢力2 (保護国): x=1..8, y=12..18, 中核 (7, 12)
    for y in 12..18 {
        for x in 1..8 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 2;
            c.color_id = 2;
            c.layers = 1;
        }
    }
    board.cells[12 * w + 7].set_core(true);
    // 勢力3 (敵): x=8..18, y=1..18, 中核 (16, 10)（遠く離す）＋突出セル (7, 11)
    for y in 1..18 {
        for x in 8..18 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 3;
            c.color_id = 3;
            c.layers = 1;
        }
    }
    board.cells[10 * w + 16].set_core(true);
    {
        // (7, 11) は宗主国1 ((6, 11), (7, 10)) と保護国2の中核 (7, 12) の双方に 4 近傍で接する
        let c = &mut board.cells[11 * w + 7];
        c.faction_id = 3;
        c.color_id = 3;
        c.layers = 1;
    }
    // 勢力4 (小国の別敵、勢力1とは隣接のみだが保護国中核を脅かさない)
    for y in 1..4 {
        for x in 0..1 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 4;
            c.color_id = 4;
            c.layers = 1;
        }
    }
    board.cells[2 * w].set_core(true);
    // (25, 10) 以降は未占領陸地で、一部に旧中核履歴ありのマスを混ぜる
    board.cells[10 * w + 25].old_core_faction = 9;
    board.cells[10 * w + 25].set_old_core_ttl(10);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "宗主A"), (2i64, "保護B"), (3i64, "敵C"), (4i64, "小敵D")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid)
        .bind(format!("u{fid}"))
        .bind(if fid == 2 { 0i64 } else { 500i64 })
        .bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (?, 1, 2, '2026')",
    )
    .bind(season_id).execute(&state.pool).await.unwrap();
    let mut db = state.pool.acquire().await.unwrap();
    for (a, b) in [(1i64, 3i64), (1, 4), (2, 3)] {
        crate::db::wars::declare(&mut db, season_id, a, b, "2026")
            .await
            .unwrap();
    }
    drop(db);

    // 戦略・戦術候補に保護国援護・沿岸奪取・前線補強・未占領ヒントが含まれること
    {
        let board_guard = state.board.read();
        let summary = BoardSummary::from_board(&board_guard);
        let hints = summary.build_unclaimed_land_hints();
        assert!(!hints.is_empty(), "未占領陸地ヒントが返るべき");
        assert!(!hints.contains(&[25, 10]), "旧中核履歴ありの未占領マスは除外するべき");

        let mut wars = HashSet::new();
        wars.insert((1i64, 3i64));
        wars.insert((1i64, 4i64));
        wars.insert((2i64, 3i64));
        let mut subjects = HashMap::new();
        subjects.insert(1u16, vec![2u16]);
        let mut rng = profile::BotRng::new(11);
        let (cands, _) = tactics::collect_tactical_candidates_with_budget(
            &board_guard,
            &summary,
            &wars,
            &subjects,
            5,
            &HashMap::new(),
            &mut rng,
            Instant::now() + std::time::Duration::from_secs(5),
            500,
        );
        assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::ProtectorateDefense) && c.fid == 1 && c.x == 7 && c.y == 11));
        assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::PortCapture) && c.fid == 1 && c.y == 1 && c.x == 8));
        assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::FrontlineReinforce) && c.fid == 1 && c.y == 1 && c.x == 7));
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 713,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 40,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Defensive);
        rt.personalities.insert(3, profile::BotPersonality::Aggressive);
        rt.personalities.insert(4, profile::BotPersonality::Expansionist);
    }
    let rep = run_step(&state).await.expect("step should succeed");
    assert!(!rep.unclaimed_land_hints.is_empty());
    assert!(rep.tactics.protectorate_defenses >= 1);
    assert!(rep.tactics.port_captures >= 1);
    assert!(rep.tactics.frontline_reinforces >= 1);
    // 宗主国1は小国の敵4よりも、保護国2の中核を脅かす敵3を優先標的とする
    let target_fid: i64 = sqlx::query_scalar(
        "SELECT auto_paint_strategy_faction_id FROM users WHERE id = 1",
    )
    .fetch_one(&state.pool).await.unwrap();
    assert_eq!(target_fid, 3);
}

#[tokio::test]
async fn debug_bot_frontline_reinforce_preserves_painter_and_capture_updates() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100: y=0 は海。勢力1(1..=7, 1..=5) と敵勢力2(8..=15, 1..=5)
    let w = 100usize;
    let h = 100usize;
    let mut terrain = vec![1u8; w * h];
    for x in 0..w {
        terrain[x] = 0;
    }
    let mut board = Board::from_terrain(w, h, &terrain);
    for y in 1..=5 {
        for x in 1..=7 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 1;
            c.color_id = 1;
            c.layers = 1;
            board.cell_painters[y * w + x] = 99;
        }
        for x in 8..=15 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 2;
            c.color_id = 2;
            c.layers = 1;
            board.cell_painters[y * w + x] = 88;
        }
    }
    board.cells[3 * w + 2].set_core(true);
    board.cells[3 * w + 14].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    {
        let guard = state.board.read();
        let chunks = guard.extract_chunks_bytes_with_diffs(&[(7, 1, guard.cells[w + 7])]);
        let pchunks = guard.extract_painter_chunks_bytes_with_diffs(&[(7, 1, 99), (8, 1, 88)]);
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        db::save_chunks_in_tx(&mut tx, season_id, &chunks).await.unwrap();
        db::save_painter_chunks_in_tx(&mut tx, season_id, &pchunks).await.unwrap();
        tx.commit().await.unwrap();
    }
    for (fid, name) in [(1i64, "防衛A"), (2i64, "敵B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', ?, ?, 1, '2026')",
        )
        .bind(fid).bind(format!("u{fid}")).bind(if fid == 1 { 500i64 } else { 0i64 }).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    let mut db_conn = state.pool.acquire().await.unwrap();
    crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
    drop(db_conn);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 931,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 10,
            step_budget_ms: 1000,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Defensive);
        rt.personalities.insert(2, profile::BotPersonality::Aggressive);
    }

    let rep = run_step(&state).await.expect("tactical step should succeed");
    assert!(rep.tactics.frontline_reinforces >= 1);
    assert!(rep.tactics.port_captures >= 1);

    // 前線補強された (7, 1) は層が増え、元の塗り主 99 を維持する
    {
        let board_guard = state.board.read();
        assert!(board_guard.cells[w + 7].layers >= 2);
        assert_eq!(board_guard.painter_at(7, 1), 99);
        // 奪取された (8, 1) は塗り主が実行者 1 に更新される
        assert_eq!(board_guard.cells[w + 8].faction_id, 1);
        assert_eq!(board_guard.painter_at(8, 1), 1);
    }
    // 実行者 1 の AP が消費されている
    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert!(ap_after < 500);
    // DB 上の塗り主チャンクからも元の塗り主 99 と奪取後 1 が維持される
    let mut reloaded = Board::from_terrain(w, h, &terrain);
    let painter_rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT chunk_id, data FROM cell_painter_chunks WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    for (cid, data) in painter_rows {
        reloaded.load_painter_chunk_bytes(cid as usize, &data).unwrap();
    }
    assert_eq!(reloaded.painter_at(7, 1), 99);
    assert_eq!(reloaded.painter_at(8, 1), 1);
}

#[tokio::test]
async fn debug_bot_aggressive_switches_target_rect_to_new_protectorate_enemy() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    // 勢力1 (宗主・Aggressive): x=1..20, y=1..20, 中核(5,5)
    for y in 1..20 {
        for x in 1..20 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 1;
            c.color_id = 1;
        }
    }
    board.cells[5 * w + 5].set_core(true);
    // 勢力2 (保護国): x=1..20, y=20..35, 中核(19, 25)
    for y in 20..35 {
        for x in 1..20 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 2;
            c.color_id = 2;
        }
    }
    board.cells[25 * w + 19].set_core(true);
    // 旧敵勢力3: x=20..35, y=1..15, 中核(30, 8)
    for y in 1..15 {
        for x in 20..35 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 3;
            c.color_id = 3;
        }
    }
    board.cells[8 * w + 30].set_core(true);
    // 新敵勢力4: x=20..40, y=20..40, 中核(35, 35)（最初は保護国中核に隣接させない）
    for y in 20..40 {
        for x in 20..40 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 4;
            c.color_id = 4;
        }
    }
    board.cells[35 * w + 35].set_core(true);
    // 保護国中核 (19, 25) の東隣 (20, 25) は中立にしておく
    board.cells[25 * w + 20].faction_id = 0;
    board.cells[25 * w + 20].color_id = 0;

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "宗主A"), (2, "保護B"), (3, "旧敵C"), (4, "新敵D")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 100, ?, 1, '2026')",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (?, 1, 2, '2026')",
    )
    .bind(season_id).execute(&state.pool).await.unwrap();
    let mut db_conn = state.pool.acquire().await.unwrap();
    for (a, b) in [(1i64, 3i64), (1, 4), (2, 4)] {
        crate::db::wars::declare(&mut db_conn, season_id, a, b, "2026").await.unwrap();
    }
    drop(db_conn);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 932,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
    }

    // 1ステップ目: 領土が少ない旧敵3の中核 (30, 8) 周辺矩形を targeted に設定
    let rep1 = run_step(&state).await.expect("step 1");
    assert!(rep1.strategy.strategy_updates >= 1);
    let t1: String = sqlx::query_scalar("SELECT auto_paint_targets FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert!(t1.contains("\"x1\":27") && t1.contains("\"y1\":5"), "targets1={t1}");

    // 2ステップ目: 新敵4が保護国中核 (19, 25) に隣接すると、目標矩形が (35, 35) 周辺へ切り替わる
    {
        let mut guard = state.board.write();
        guard.cells[25 * w + 20].faction_id = 4;
        guard.cells[25 * w + 20].color_id = 4;
    }
    let rep2 = run_step(&state).await.expect("step 2");
    assert!(rep2.strategy.strategy_updates >= 1);
    let t2: String = sqlx::query_scalar("SELECT auto_paint_targets FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert!(t2.contains("\"x1\":32") && t2.contains("\"y1\":32"), "targets2={t2}");

    // 3ステップ目: 同条件での再実行は無更新
    let rep3 = run_step(&state).await.expect("step 3");
    assert_eq!(rep3.strategy.strategy_updates, 0);
}

#[tokio::test]
async fn online_user_and_human_led_faction_are_skipped_by_bot() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();
    let w = state.board.read().width;

    // 2勢力を隣接させ、ユーザー1（オンライン・勢力1リーダー）とユーザー2（オフライン・勢力2リーダー）を配置
    {
        let mut board = state.board.write();
        for x in 10..15 {
            board.cells[10 * w + x].terrain = 1;
            board.cells[10 * w + x].faction_id = 1;
            board.cells[10 * w + x].color_id = 1;
            board.cells[10 * w + x].layers = 1;
            board.cells[10 * w + x].flags = 0;
        }
        board.cells[10 * w + 10].set_core(true);
        for x in 15..20 {
            board.cells[10 * w + x].terrain = 1;
            board.cells[10 * w + x].faction_id = 2;
            board.cells[10 * w + x].color_id = 2;
            board.cells[10 * w + x].layers = 1;
            board.cells[10 * w + x].flags = 0;
        }
        board.cells[10 * w + 19].set_core(true);
        board.cells[10 * w + 20].terrain = 1;
        board.cells[10 * w + 20].faction_id = 0;
    }

    for (id, name, color_id, leader_id) in [(1i64, "人間勢力", 1i64, 1i64), (2, "Bot勢力", 2, 2)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(id)
        .bind(season_id)
        .bind(name)
        .bind(color_id)
        .bind(leader_id)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    for (uid, uname, fid) in [(1i64, "human_u", 1i64), (2, "bot_u", 2)] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_mode, auto_paint_strategy, created_at)
             VALUES (?, ?, 'h', 50, ?, 1, 'targeted', 'defend', '2026')",
        )
        .bind(uid)
        .bind(uname)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
            .bind(fid)
            .bind(uid)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // ユーザー1を現行盤面世代のアクティブ WS 接続（オンライン）として登録
    let mgen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 1);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 933,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 10,
            ..Default::default()
        },
    );

    let rep = run_step(&state).await.expect("step with online user");
    // 人間リーダー勢力が関わるため宣戦されない
    assert_eq!(rep.strategy.wars_declared, 0);

    // ユーザー1（オンライン）の自動塗り設定と AP は変更されない
    let (u1_ap, u1_mode, u1_strat): (i64, String, String) =
        sqlx::query_as("SELECT ap, auto_paint_mode, auto_paint_strategy FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u1_ap, 50);
    assert_eq!(u1_mode, "targeted");
    assert_eq!(u1_strat, "defend");

    // ユーザー2（オフライン）の自動塗り設定は平時リセットされる
    let (u2_mode, u2_strat): (String, String) =
        sqlx::query_as("SELECT auto_paint_mode, auto_paint_strategy FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u2_mode, "all");
    assert_eq!(u2_strat, "default");
}

#[tokio::test]
async fn unrunnable_human_candidates_do_not_exhaust_tactical_candidate_cap() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();
    let w = 500usize;
    let h = 50usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    // 各行左半分 (x=0..250): 人間のみの交戦2勢力 (fid=1, 2) の密な前線
    for y in 0..h {
        for x in 0..250 {
            let fid = if (x + y) % 2 == 0 { 1u16 } else { 2u16 };
            let c = &mut board.cells[y * w + x];
            c.faction_id = fid;
            c.color_id = fid as u8;
        }
    }
    board.cells[0].set_core(true);
    board.cells[1].set_core(true);
    // 右側 (x=400..410): 行動可能な Bot 勢力 (fid=3) と敵対 Bot 勢力 (fid=4)
    for y in 0..h {
        for x in 400..405 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 3;
            c.color_id = 3;
        }
        for x in 405..410 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 4;
            c.color_id = 4;
        }
    }
    board.cells[400].set_core(true);
    board.cells[409].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "人間A"), (2, "人間B"), (3, "BotC"), (4, "BotD")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (?, ?, 'h', 100, ?, 1, '2026')",
        )
        .bind(fid).bind(format!("u{fid}")).bind(fid)
        .execute(&state.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 2, "2026").await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 3, 4, "2026").await.unwrap();
    }

    // 勢力1・2のメンバーは両方オンライン（人間操作中）
    let mgen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 1);
    state.ws_user_counts.insert((mgen, 2), 1);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 77,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 100,
            max_tactical_actions_per_step: 1,
            step_budget_ms: 5000,
            ..Default::default()
        },
    );

    let rep = run_step(&state).await.expect("tactical step should succeed");
    assert_eq!(rep.tactical_actions, 1, "Bot should execute 1 action despite dense human frontline");

    let (u1_ap, u2_ap): (i64, i64) = (
        sqlx::query_scalar("SELECT ap FROM users WHERE id = 1").fetch_one(&state.pool).await.unwrap(),
        sqlx::query_scalar("SELECT ap FROM users WHERE id = 2").fetch_one(&state.pool).await.unwrap(),
    );
    assert_eq!(u1_ap, 100);
    assert_eq!(u2_ap, 100);
}

#[tokio::test]
async fn tactical_bridge_notifies_remote_island_once_after_commit() {
    let state = std::sync::Arc::new(setup_test_state().await);
    let mut terrain = vec![1; 10000];
    terrain[200..300].fill(0);
    let mut board = Board::from_terrain(100, 100, &terrain);
    for i in [504, 304, 180] {
        board.cells[i].faction_id = 1;
        board.cells[i].layers = 1;
        board.cells[i].set_core(i == 504);
    }
    board.cell_encirclement.insert(180, crate::board::CellEncirclement {
        owner_faction_id: 1, ticks: 2,
    });
    let mut tx = db::begin_immediate(&state.pool).await.unwrap();
    db::replace_encirclement_in_tx(&mut tx, 1, &board.cell_encirclement).await.unwrap();
    tx.commit().await.unwrap();
    *state.board.write() = board;
    let get = || crate::api::get_board_encirclement(
        axum::extract::ConnectInfo("127.0.0.1:42".parse().unwrap()),
        axum::extract::State(state.clone()), Default::default(),
    );
    let before = axum::body::to_bytes(get().await.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&before).contains("[180,1,2]"));
    let mut events = state.broadcast_tx.subscribe();
    let mut changes = state.broadcast_diff_tx.subscribe();
    for x in [2, 4] {
        let cell = state.board.read().cells[304];
        let diffs = vec![(x, 4, cell)];
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let supply = tactics::persist_tactical_supply(&state, &mut tx, 1, &diffs, true).await.unwrap();
        let chunks = state.board.read().extract_chunks_bytes_with_diffs(&diffs);
        db::save_chunks_in_tx(&mut tx, 1, &chunks).await.unwrap();
        assert!(events.try_recv().is_err());
        tx.commit().await.unwrap();
        publish_tactical_board(&state, &TacticalPlan {
            cell_diffs: diffs.clone(), supply, ..Default::default()
        });
        let version = state.snapshot_version.load(std::sync::atomic::Ordering::Acquire);
        assert_eq!(&changes.try_recv().unwrap()[..], crate::protocol::encode_cell_diff_batch(version, &diffs));
        if x == 4 {
            let frame = events.try_recv().unwrap();
            let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            assert_eq!(event["type"], "encirclement_changed");
            assert_eq!(event["board_version"], version);
            let after = axum::body::to_bytes(get().await.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&after).unwrap();
            assert_eq!(json["board_version"], version);
            assert_eq!(json["supply_cut_cells"], serde_json::json!([]));
        }
        assert!(events.try_recv().is_err());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE cell_idx=180")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(count, i64::from(x != 4));
        assert_eq!(state.board.read().cell_encirclement.contains_key(&180), x != 4);
    }
}

async fn fixed_tactical_plan(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    wars: &HashSet<(i64, i64)>,
) -> TacticalPlan {
    let summary = strategy::BoardSummary::from_board(&state.board.read());
    // 回廊のテストでは無関係な空き沿岸への拡張を抑える。
    let points = if wars.is_empty() { HashMap::new() } else { HashMap::from([(1, -1), (2, -1)]) };
    let cfg = DebugBotConfig {
        mode: DebugBotMode::Tactical,
        max_tactical_actions_per_step: 2,
        step_budget_ms: 5000,
        ..Default::default()
    };
    tactics::run_tactical_step(
        state, tx, 1, &summary, wars, &HashMap::new(), &HashMap::new(),
        &points, &HashMap::new(), &HashSet::new(), &cfg, &HashMap::new(),
        &mut profile::BotRng::new(6),
    ).await.unwrap()
}

#[tokio::test]
async fn tactical_coast_matches_manual_initial_cores_and_persists_quota() {
    use crate::board::{ActionMode, compute_all_factions_economy};
    for (used, old_owner, expected_used, cores) in [
        (99, 0, 100, 2), (98, 3, 98, 1), (99, 1, 99, 3), (100, 0, 100, 1),
    ] {
        let state = setup_n_faction_state(3).await;
        state.game_rules.write().max_development = 1;
        sqlx::query("UPDATE factions SET territory_count=1, core_count=1, initial_core_used=? WHERE id=1")
            .bind(used).execute(&state.pool).await.unwrap();
        let mut terrain = vec![0; 10000];
        terrain[110..=112].fill(1);
        let mut manual = Board::from_terrain(100, 100, &terrain);
        let core = &mut manual.cells[111];
        core.faction_id = 1;
        core.color_id = 1;
        core.layers = 1;
        core.set_core(true);
        manual.set_development_in_place(11, 1, 1);
        for i in [110, 112] {
            if old_owner != 0 {
                manual.cells[i].old_core_faction = old_owner;
                manual.cells[i].set_old_core_ttl(5);
            }
        }
        manual.mark_chunk_dirty(11, 1);
        let mut board = Board::from_terrain(100, 100, &terrain);
        board.cells.clone_from(&manual.cells);
        board.cell_development.clone_from(&manual.cell_development);
        board.mark_chunk_dirty(11, 1);
        *state.board.write() = board;
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let plan = fixed_tactical_plan(&state, &mut tx, &HashSet::new()).await;
        assert_eq!(plan.report.coastal_landings, 2);
        let rules = state.current_game_rules();
        let costs = state.current_cost_config();
        let mut quota = rules.initial_core_quota - used as u32;
        let mut ap = 100i64;
        for &(x, y, _) in &plan.painter_diffs {
            let (x, y) = (x as usize, y as usize);
            let eval = manual.evaluate_action_with_all(x, y, 1, ActionMode::Paint, 1, &costs, &rules).unwrap();
            let consume = manual.should_consume_initial_core_for_action(x, y, 1, eval, quota);
            let (next, spent) = manual.compute_evaluated_action_with_rules(x, y, 1, 1, 1, eval, consume, &rules);
            quota -= u32::from(spent);
            ap -= i64::from(eval.cost);
            manual.cells[y * 100 + x] = next;
            manual.mark_chunk_dirty(x, y);
            manual.set_development_in_place(x, y, 1);
        }
        assert_eq!(state.board.read().cells[110].faction_id, 0);
        tx.commit().await.unwrap();
        publish_tactical_board(&state, &plan);
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT initial_core_used, territory_count, core_count, ap FROM factions f JOIN users u ON u.faction_id=f.id WHERE f.id=1"
        ).fetch_one(&state.pool).await.unwrap();
        assert_eq!(counts, (expected_used, 3, cores, ap));
        let bytes: Vec<u8> = sqlx::query_scalar("SELECT data FROM chunks WHERE season_id=1 AND chunk_id=0")
            .fetch_one(&state.pool).await.unwrap();
        let mut loaded = Board::from_terrain(100, 100, &terrain);
        loaded.load_chunk_bytes(0, &bytes).unwrap();
        let live = state.board.read();
        assert_eq!(loaded.extract_chunk_bytes(0), manual.extract_chunk_bytes(0));
        assert_eq!(live.extract_chunk_bytes(0), manual.extract_chunk_bytes(0));
        let income = |b| compute_all_factions_economy(b, &HashSet::new(), &[], &costs, &rules)[&1].income;
        assert_eq!(income(&live), income(&manual));
    }
}

#[tokio::test]
async fn tactical_capture_rechecks_frontline_supply_before_spending_ap() {
    use crate::board::ActionMode;
    for bypass in [false, true] {
        let state = setup_n_faction_state(3).await;
        state.game_rules.write().max_development = 1;
        let mut terrain = vec![1; 10000];
        terrain[1118] = 0; // 遠隔前線だけが接する湖。中核側に港はない。
        let mut board = Board::from_terrain(100, 100, &terrain);
        let mut put = |idx: usize, fid: u16, core: bool, layers: u8| {
            let cell = &mut board.cells[idx];
            cell.faction_id = fid;
            cell.color_id = fid as u8;
            cell.layers = layers;
            cell.set_core(core);
            board.mark_chunk_dirty(idx % 100, idx / 100);
        };
        for x in 10..=18 {
            put(1000 + x, 2, x == 10, 1);
        }
        if bypass {
            for x in 13..=15 {
                put(1100 + x, 2, false, 1);
            }
        }
        put(914, 1, true, 3);
        put(1019, 3, true, 3);
        *state.board.write() = board;
        for sql in [
            "UPDATE users SET ap=0 WHERE id=3",
            "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id)
             VALUES(1,1,2,'2026',1),(1,2,3,'2026',2)",
        ] {
            sqlx::query(sql).execute(&state.pool).await.unwrap();
        }
        let mut tx = db::begin_immediate(&state.pool).await.unwrap();
        let plan = fixed_tactical_plan(&state, &mut tx, &HashSet::from([(1, 2), (2, 3)])).await;
        assert_eq!(plan.report.core_defenses, 1);
        assert_eq!(plan.cell_diffs[0].0, 14);
        assert_eq!(state.board.read().cells[1014].faction_id, 2);
        assert_eq!(state.board.read().cells[1018].layers, 1);
        let costs = state.current_cost_config();
        let rules = state.current_game_rules();
        let mut manual = Board::from_terrain(100, 100, &terrain);
        manual.cells.clone_from(&state.board.read().cells);
        manual.mark_chunk_dirty(14, 10);
        let reinforce = |b: &Board| b.evaluate_action_with_all(18, 10, 2, ActionMode::Paint, 2, &costs, &rules);
        assert!(reinforce(&manual).is_ok());
        let attack = manual.evaluate_action_with_all(14, 10, 1, ActionMode::Paint, 1, &costs, &rules).unwrap();
        manual.cells[1014] = manual.compute_evaluated_action_with_rules(14, 10, 1, 1, 1, attack, false, &rules).0;
        manual.mark_chunk_dirty(14, 10);
        let result = reinforce(&manual);
        assert_eq!(result.is_ok(), bypass);
        assert_eq!(plan.report.frontline_reinforces, usize::from(bypass));
        assert_eq!(plan.report.actions_applied, 1 + usize::from(bypass));
        tx.commit().await.unwrap();
        publish_tactical_board(&state, &plan);
        let aps: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users WHERE id IN (1,2) ORDER BY id")
            .fetch_all(&state.pool).await.unwrap();
        assert_eq!(aps, [100 - i64::from(attack.cost), 100 - result.map_or(0, |e| i64::from(e.cost))]);
        let captures: i64 = sqlx::query_scalar("SELECT faction_a_captures FROM diplomacy_wars WHERE faction_a=1 AND faction_b=2")
            .fetch_one(&state.pool).await.unwrap();
        assert_eq!(captures, 1);
        let logs: Vec<(i64, i64, String)> = sqlx::query_as(
            "SELECT user_id, target_faction_id, summary FROM player_logs ORDER BY user_id"
        ).fetch_all(&state.pool).await.unwrap();
        assert_eq!(logs.len(), 1 + usize::from(bypass));
        assert_eq!(logs[0], (1, 2, format!("戦術Bot (14,10) 領土奪取 (-{} AP)", 100 - aps[0])));
        if bypass {
            assert_eq!(logs[1], (2, 0, format!("戦術Bot (18,10) 重ね塗り (-{} AP)", 100 - aps[1])));
        }
        assert_eq!(plan.updated_user_aps.len(), 1 + usize::from(bypass));
        for &(uid, ap) in &plan.updated_user_aps {
            assert_eq!(ap, aps[uid as usize - 1]);
        }
        let bytes: Vec<u8> = sqlx::query_scalar("SELECT data FROM chunks WHERE season_id=1 AND chunk_id=0")
            .fetch_one(&state.pool).await.unwrap();
        let live = state.board.read();
        assert_eq!(live.cells[1014].faction_id, 1);
        assert_eq!(live.cells[1018].layers, 1 + u8::from(bypass));
        assert_eq!(live.extract_chunk_bytes(0), bytes);
    }
}

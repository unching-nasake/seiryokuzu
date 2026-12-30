use super::*;

#[tokio::test]
async fn debug_bot_dynamic_alliance_form_and_join_respects_situation_and_rules() {
    let state = setup_multi_faction_state().await;
    let season_id = state.current_season_id();

    // 1 と 2 が共通の敵 3 と交戦中、4 は再加盟クールダウン中
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
            .await
            .unwrap();
        crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO alliance_cooldowns(season_id, faction_id, remaining_ticks) VALUES (?, 4, 10)",
    )
    .bind(season_id)
    .execute(&state.pool)
    .await
    .unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 101,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 1.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );

    let report = run_step(&state).await.expect("alliance form step should succeed");
    assert_eq!(report.strategy.alliances_formed, 1);
    assert_eq!(report.strategy.alliances_joined, 0);
    assert_eq!(report.strategy.alliances_left, 0);

    // クールダウン中の 4 は除外され、共通の敵 3 を持つ 1 と 2 が結成する
    let members: Vec<i64> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE season_id = ? ORDER BY faction_id",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(members, vec![1, 2]);

    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(kinds.contains(&"alliance_formed".to_string()));
    assert!(kinds.contains(&"alliance_joined".to_string()));

    // クールダウン解除後、4 も 3 と交戦中なら既存同盟へ途中参加する（敵の 3 は参加不可）
    sqlx::query("DELETE FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 4")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 4, 3, "2026")
            .await
            .unwrap();
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 202,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 1.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );

    let report2 = run_step(&state).await.expect("alliance join step should succeed");
    assert_eq!(report2.strategy.alliances_joined, 1);

    let members2: Vec<i64> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE season_id = ? ORDER BY faction_id",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(members2, vec![1, 2, 4]);
}

#[tokio::test]
async fn debug_bot_dynamic_alliance_leave_applies_cooldown_and_dissolves_empty() {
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
    }

    // 1 と 2 が同盟中かつ互いにしか隣接していない（拡張詰まり）
    let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '旧同盟', 120)")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
    sqlx::query(
        "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
         VALUES (?, ?, 1, 1), (?, ?, 2, 0)",
    )
    .bind(season_id)
    .bind(aid)
    .bind(season_id)
    .bind(aid)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut ev_rx = state.broadcast_tx.subscribe();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 303,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 1.0,
            alliance_join_prob: 1.0,
            alliance_leave_prob: 1.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    // 1 ステップ目: 拡張詰まりの Aggressive (1) が離反し、同ステップでの即再加盟は起きない
    let rep1 = run_step(&state).await.expect("leave step 1 should succeed");
    assert_eq!(rep1.strategy.alliances_left, 1);
    assert_eq!(rep1.strategy.alliances_joined, 0);
    assert_eq!(rep1.strategy.alliances_formed, 0);

    let remaining: Vec<i64> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY faction_id",
    )
    .bind(aid)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(remaining, vec![2]);

    let expected_cd = i64::from(state.current_game_rules().alliance_rejoin_cooldown_ticks);
    if expected_cd > 0 {
        let cd: Option<i64> = sqlx::query_scalar(
            "SELECT remaining_ticks FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 1",
        )
        .bind(season_id)
        .fetch_optional(&state.pool)
        .await
        .unwrap();
        assert_eq!(cd, Some(expected_cd));
    }

    let mut saw_alliance_changed = false;
    while let Ok(frame) = ev_rx.try_recv() {
        if String::from_utf8_lossy(&frame).contains("alliance_changed") {
            saw_alliance_changed = true;
        }
    }
    assert!(saw_alliance_changed, "離反後に alliance_changed が配信されるべき");

    // 2 ステップ目: 単独残存となった 2 も脱退し、空になった同盟が解散される
    let rep2 = run_step(&state).await.expect("leave step 2 should succeed");
    assert_eq!(rep2.strategy.alliances_left, 1);
    let alliance_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alliances WHERE season_id = ?")
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(alliance_count, 0);

    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert!(kinds.contains(&"alliance_left".to_string()));
    assert!(kinds.contains(&"alliance_dissolved".to_string()));
}

#[tokio::test]
async fn debug_bot_dynamic_war_restrains_overstretched_and_ceasefire_prefers_strained() {
    // 1. 圧倒的優勢な Aggressive vs Aggressive の戦争は停戦せず、
    //    多正面戦・Defensive の戦争は停戦スケジュールされること
    let state = setup_multi_faction_state().await;
    let season_id = state.current_season_id();

    // 勢力1に領土の大半を与えて圧倒的優勢にする（1=7500, 2=500, 3=1000, 4=1000）
    {
        let mut board = state.board.write();
        for y in 0..100 {
            for x in 0..100 {
                let fid: u16 = if y < 75 {
                    1
                } else if x < 20 {
                    2
                } else if x < 60 {
                    3
                } else {
                    4
                };
                let cell = &mut board.cells[y * 100 + x];
                cell.faction_id = fid;
                cell.color_id = fid as u8;
                cell.set_core(false);
            }
        }
        board.cells[10 * 100 + 10].set_core(true);
        board.cells[90 * 100 + 10].set_core(true);
        board.cells[90 * 100 + 40].set_core(true);
        board.cells[90 * 100 + 80].set_core(true);
    }

    // 1(圧倒的優勢・Aggressive) vs 2(Aggressive) のみ交戦中 → 停戦スコアが負なので停戦されない
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
            .await
            .unwrap();
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 404,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        rt.personalities.insert(2, profile::BotPersonality::Aggressive);
        rt.personalities.insert(3, profile::BotPersonality::Defensive);
        rt.personalities.insert(4, profile::BotPersonality::Defensive);
    }
    let rep_no_cf = run_step(&state).await.expect("step without ceasefire should succeed");
    assert_eq!(rep_no_cf.strategy.ceasefires_scheduled, 0);

    // 3(Defensive) vs 4(Defensive) を追加すると、こちらが優先的に停戦スケジュールされる
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 3, 4, "2026")
            .await
            .unwrap();
    }
    let rep_cf = run_step(&state).await.expect("step with ceasefire should succeed");
    assert_eq!(rep_cf.strategy.ceasefires_scheduled, 1);

    let scheduled: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT sender, recipient FROM ceasefire_schedules WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(scheduled, vec![(3, 4)]);

    // 2. 隣接する未交戦ペアでも、双方が中核危機・多正面戦下なら宣戦を自制すること
    //    (3 と 4 は 1・2 と交戦中で中核脅威下、1 と 4 の隣接ペアのみ未交戦)
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
            .await
            .unwrap();
        crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
            .await
            .unwrap();
        crate::db::wars::declare(&mut db, season_id, 2, 4, "2026")
            .await
            .unwrap();
    }
    // 勢力1の中核 (10,10) の隣を敵3に、勢力4の中核 (80,90) の隣を敵2にして双方を中核危機にする
    {
        let mut board = state.board.write();
        board.cells[10 * 100 + 11].faction_id = 3;
        board.cells[10 * 100 + 11].color_id = 3;
        board.cells[90 * 100 + 81].faction_id = 2;
        board.cells[90 * 100 + 81].color_id = 2;
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 505,
            war_declare_prob: 1.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Defensive);
        rt.personalities.insert(4, profile::BotPersonality::Defensive);
    }
    // 1 と 4 は盤面上で隣接かつ未交戦だが、双方が多正面戦＋中核危機のため宣戦を自制する
    let rep_restrain = run_step(&state).await.expect("restrain step should succeed");
    assert_eq!(rep_restrain.strategy.wars_declared, 0);
}

#[tokio::test]
async fn debug_bot_ally_join_reloads_actual_wars_excluding_truce_wait() {
    // 勢力1(宣戦国A) + 勢力2(途中参戦X) の同盟、勢力3(防衛B) + 勢力4(防衛C) の同盟
    // X(2) と C(4) は不可侵中。勢力5(中立D) は C(4) と交戦中。
    let state = setup_n_faction_state(5).await;
    let season_id = state.current_season_id();

    let aid_att = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '攻同盟', 10)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    let aid_def = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '防同盟', 20)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    for (aid, fid, des) in [(aid_att, 1i64, 1i64), (aid_att, 2, 0), (aid_def, 3, 1), (aid_def, 4, 0)] {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, ?)")
            .bind(season_id).bind(aid).bind(fid).bind(des).execute(&state.pool).await.unwrap();
    }

    // X(2) - C(4) の不可侵を設定
    sqlx::query("INSERT INTO diplomacy_truces(season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (?, 2, 4, 20, '2026')")
        .bind(season_id).execute(&state.pool).await.unwrap();
    // A(1) が B(3) に宣戦布告 -> B(3)・C(4) が防衛側、X(2) は未参戦
    let (war_id_1, war_id_2) = {
        let mut db = state.pool.acquire().await.unwrap();
        let w1 = crate::db::wars::declare(&mut db, season_id, 1, 3, "2026").await.unwrap();
        // D(5) と C(4) の交戦を作成
        let w2 = crate::db::wars::declare(&mut db, season_id, 5, 4, "2026").await.unwrap();
        (w1, w2)
    };

    // 別戦役だけを予約済みにする。war_id_1 の A-B / A-C に個別予約があると
    // 同じ戦線を含む一括停戦は提案できない。
    sqlx::query("INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick) VALUES (?, ?, 5, 3, 999)")
        .bind(season_id).bind(war_id_2).execute(&state.pool).await.unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 707,
            war_declare_prob: 0.0,
            ally_join_prob: 1.0,
            ceasefire_prob: 1.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
        rt.personalities.insert(3, profile::BotPersonality::Defensive);
        rt.personalities.insert(4, profile::BotPersonality::Defensive);
    }

    let rep = run_step(&state).await.expect("ally join + ceasefire step should succeed");
    assert_eq!(rep.strategy.ally_joins, 1);

    // X(2)-B(3) は即交戦、X(2)-C(4) は不可侵待ち（diplomacy_wars にない）
    let x_wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ? AND (faction_a = 2 OR faction_b = 2)",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(x_wars, vec![(2, 3)]);

    // X(2)-C(4) には個別停戦も一括停戦も予約されず、X(2)-B(3) を含む war_id_1 の一括停戦のみ予約される
    let xc_sched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND sender IN (2, 4) AND recipient IN (2, 4)",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(xc_sched, 0, "不可侵待ちの X-C に停戦予約してはならない");
    let x_indiv_sched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND war_id = 0 AND (sender = 2 OR recipient = 2)",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(x_indiv_sched, 0, "Botは同盟戦で自発的に個別停戦を提案しない");
    let w1_sched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND war_id = ?",
    )
    .bind(season_id)
    .bind(war_id_1)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(w1_sched, 1);
    assert_eq!(rep.strategy.campaign_ceasefires_scheduled, 1);
}

#[tokio::test]
async fn debug_bot_ally_join_filters_ineligible_before_top_candidates() {
    // 勢力1(宣戦国), 勢力2..=6(脱退済み・資格なし高得点5勢力), 勢力7(資格あり6番目), 勢力8(防衛側)
    let state = setup_n_faction_state(8).await;
    let season_id = state.current_season_id();

    let aid_att = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '攻同盟', 10)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1)")
        .bind(season_id).bind(aid_att).execute(&state.pool).await.unwrap();
    for fid in 2..=7i64 {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, 0)")
            .bind(season_id).bind(aid_att).bind(fid).execute(&state.pool).await.unwrap();
    }
    let war_id = {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 8, "2026").await.unwrap()
    };
    // 2..=6 を同盟から脱退させて参戦資格を失わせる（war_members 行は joined=0 のまま残る）
    for fid in 2..=6i64 {
        sqlx::query("DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?")
            .bind(aid_att).bind(fid).execute(&state.pool).await.unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 808,
            war_declare_prob: 0.0,
            ally_join_prob: 1.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        for fid in 2..=6i64 {
            rt.personalities.insert(fid, profile::BotPersonality::Aggressive);
        }
        rt.personalities.insert(7, profile::BotPersonality::Defensive);
    }

    let rep = run_step(&state).await.expect("eligible 6th faction should join");
    assert_eq!(rep.strategy.ally_joins, 1);

    let joined_fids: Vec<i64> = sqlx::query_scalar(
        "SELECT fid FROM war_members WHERE war_id = ? AND attacking = 1 AND joined = 1 ORDER BY fid",
    )
    .bind(war_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(joined_fids, vec![1, 7]);
}

#[tokio::test]
async fn debug_bot_ceasefire_skips_already_scheduled_before_top_cap() {
    // 4 組の戦争を用意し、上位 3 組を予約済みにしても 4 組目が選ばれること
    let state = setup_n_faction_state(8).await;
    let season_id = state.current_season_id();
    {
        let mut db = state.pool.acquire().await.unwrap();
        for (a, b) in [(1i64, 2i64), (3, 4), (5, 6), (7, 8)] {
            crate::db::wars::declare(&mut db, season_id, a, b, "2026").await.unwrap();
        }
    }
    for (a, b) in [(1i64, 2i64), (3, 4), (5, 6)] {
        sqlx::query("INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick) VALUES (?, 0, ?, ?, 555)")
            .bind(season_id).bind(a).bind(b).execute(&state.pool).await.unwrap();
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 909,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        for fid in 1..=8i64 {
            rt.personalities.insert(fid, profile::BotPersonality::Defensive);
        }
    }

    let rep = run_step(&state).await.expect("4th unscheduled pair should be picked");
    assert_eq!(rep.strategy.ceasefires_scheduled, 1);

    let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT sender, recipient, effective_tick FROM ceasefire_schedules WHERE season_id = ? ORDER BY sender, recipient",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], (1, 2, 555));
    assert_eq!(rows[1], (3, 4, 555));
    assert_eq!(rows[2], (5, 6, 555));
    assert_eq!((rows[3].0, rows[3].1), (7, 8));
}

#[tokio::test]
async fn debug_bot_alliance_leave_considers_unclaimed_adjacent_land() {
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
    }
    // 勢力1 と勢力2 の外周に未占領陸地を作る（隣接空地あり）
    {
        let mut board = state.board.write();
        for y in 0..100 {
            board.cells[y * 100].faction_id = 0;
            board.cells[y * 100].color_id = 0;
            board.cells[y * 100 + 99].faction_id = 0;
            board.cells[y * 100 + 99].color_id = 0;
        }
    }
    let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '同盟X', 120)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1), (?, ?, 2, 0)")
        .bind(season_id).bind(aid).bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 111,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 1.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    // 隣接空地があるので「拡張詰まり」にならず離反しない
    let rep_open = run_step(&state).await.expect("open land step should succeed");
    assert_eq!(rep_open.strategy.alliances_left, 0);

    // 同じ条件で隣接空地だけ埋める（拡張詰まり）と離反する
    {
        let mut board = state.board.write();
        for y in 0..100 {
            board.cells[y * 100].faction_id = 1;
            board.cells[y * 100].color_id = 1;
            board.cells[y * 100 + 99].faction_id = 2;
            board.cells[y * 100 + 99].color_id = 2;
        }
    }
    let rep_closed = run_step(&state).await.expect("closed land step should succeed");
    assert_eq!(rep_closed.strategy.alliances_left, 1);
}

#[tokio::test]
async fn debug_bot_alliance_founder_is_seeded_and_not_fixed_to_smaller_id() {
    let mut founders = std::collections::HashSet::new();
    for seed in 1u64..40 {
        let state = setup_n_faction_state(2).await;
        let season_id = state.current_season_id();
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 1.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        let rep = run_step(&state).await.unwrap();
        assert_eq!(rep.strategy.alliances_formed, 1);
        let founder: i64 = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE season_id = ? AND designated = 1",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        founders.insert(founder);
        if founders.len() == 2 {
            // 同一シードでの再現性も確認
            let replay = setup_n_faction_state(2).await;
            let replay_sid = replay.current_season_id();
            update_config(
                &replay,
                DebugBotConfig {
                    mode: DebugBotMode::Full,
                    seed,
                    war_declare_prob: 0.0,
                    ally_join_prob: 0.0,
                    ceasefire_prob: 0.0,
                    alliance_prob: 1.0,
                    alliance_join_prob: 0.0,
                    alliance_leave_prob: 0.0,
                    diplomacy_interval_steps: 1,
                    max_tactical_actions_per_step: 0,
                    ..Default::default()
                },
            );
            run_step(&replay).await.unwrap();
            let replay_founder: i64 = sqlx::query_scalar(
                "SELECT faction_id FROM alliance_members WHERE season_id = ? AND designated = 1",
            )
            .bind(replay_sid)
            .fetch_one(&replay.pool)
            .await
            .unwrap();
            assert_eq!(replay_founder, founder);
            break;
        }
    }
    assert!(founders.contains(&1) && founders.contains(&2), "両勢力が盟主になり得るべき: {founders:?}");
}

#[tokio::test]
async fn debug_bot_alliance_history_failure_rolls_back_state_cooldown_and_broadcast() {
    let state = setup_n_faction_state(2).await;
    let season_id = state.current_season_id();
    let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '旧同盟', 120)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1), (?, ?, 2, 0)")
        .bind(season_id).bind(aid).bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

    sqlx::query(
        "CREATE TRIGGER fail_timelapse_events
         BEFORE INSERT ON timelapse_events
         BEGIN
             SELECT RAISE(ABORT, 'injected timelapse failure');
         END;",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let mut ev_rx = state.broadcast_tx.subscribe();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 333,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 1.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    let err = run_step(&state).await.expect_err("history insert failure should fail tx");
    assert!(err.contains("外交ステップ失敗"), "unexpected error: {err}");

    let members: Vec<i64> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY faction_id",
    )
    .bind(aid)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(members, vec![1, 2], "所属がロールバックされるべき");

    let cd_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(cd_count, 0, "クールダウンがロールバックされるべき");
    assert_eq!(state.debug_bot.lock().step_count, 0, "step_count が進まないべき");
    assert!(ev_rx.try_recv().is_err(), "失敗時に配信してはならない");
}

#[tokio::test]
async fn debug_bot_dynamic_protectorate_form_and_revolt() {
    let state = setup_n_faction_state(3).await;
    let season_id = state.current_season_id();
    // 勢力1(大国: 8000マス) と 勢力2(小国: 1000マス) と 勢力3(同盟所属: 1000マス)
    {
        let mut board = state.board.write();
        for y in 0..100 {
            for x in 0..100 {
                let fid: u16 = if x < 80 {
                    1
                } else if x < 90 {
                    2
                } else {
                    3
                };
                let cell = &mut board.cells[y * 100 + x];
                cell.faction_id = fid;
                cell.color_id = fid as u8;
                cell.set_core(false);
            }
        }
        board.cells[50 * 100 + 40].set_core(true);
        board.cells[50 * 100 + 85].set_core(true);
        board.cells[50 * 100 + 95].set_core(true);
    }
    // 勢力3を同盟に所属させて保護国候補から除外されることも確認
    let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '既存同盟', 50)")
        .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
    sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 3, 1)")
        .bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

    let mut ev_rx = state.broadcast_tx.subscribe();
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 606,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 1.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Expansionist);
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    // 1. 大国1が非同盟の弱小2を保護国化
    let rep = run_step(&state).await.expect("protectorate form should succeed");
    assert_eq!(rep.strategy.protectorates_formed, 1);

    let rels: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rels, vec![(1, 2)]);

    let mut saw_prot_changed = false;
    while let Ok(frame) = ev_rx.try_recv() {
        if String::from_utf8_lossy(&frame).contains("protectorate_changed") {
            saw_prot_changed = true;
        }
    }
    assert!(saw_prot_changed, "保護国成立後に protectorate_changed が配信されるべき");

    // 2. 保護国2が宗主国1と同等以上に成長し Aggressive なら独立戦争を起こす
    {
        let mut board = state.board.write();
        for y in 0..100 {
            for x in 45..90 {
                let cell = &mut board.cells[y * 100 + x];
                cell.faction_id = 2;
                cell.color_id = 2;
            }
        }
    }
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 607,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 1.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        rt.personalities.insert(2, profile::BotPersonality::Aggressive);
    }

    let rep2 = run_step(&state).await.expect("protectorate revolt should succeed");
    assert_eq!(rep2.strategy.protectorate_revolts, 1);

    let rels_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorates WHERE season_id = ?")
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(rels_after, 0);

    let wars_after: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(wars_after, vec![(1, 2)]);

    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert!(kinds.contains(&"protectorate_formed".to_string()));
    assert!(kinds.contains(&"protectorate_ended".to_string()));
}

#[tokio::test]
async fn debug_bot_alliance_transfer_and_kick_respects_situation_and_rules() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100 盤面:
    // 勢力1 (弱小盟主: 100マス), 勢力2 (最大メンバー: 1000マス), 勢力3 (孤立小国: 100マス)
    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..10 {
        for x in 0..10 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 1;
            c.color_id = 1;
        }
    }
    board.cells[0].set_core(true);
    for y in 0..50 {
        for x in 10..30 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 2;
            c.color_id = 2;
        }
    }
    board.cells[25 * w + 20].set_core(true);
    for y in 80..90 {
        for x in 80..90 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 3;
            c.color_id = 3;
        }
    }
    board.cells[85 * w + 85].set_core(true);
    // 勢力4 (同盟外の敵。war_offers の掃除確認用)
    for y in 0..10 {
        for x in 30..40 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 4;
            c.color_id = 4;
        }
    }
    board.cells[5 * w + 35].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "盟主A"), (2i64, "強国B"), (3i64, "孤立C"), (4i64, "敵D")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '北方同盟', 100)",
    )
    .bind(season_id).execute(&state.pool).await.unwrap();
    for (fid, des) in [(1i64, 1i64), (2, 0), (3, 0)] {
        sqlx::query(
            "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
             VALUES (?, 1, ?, ?)",
        )
        .bind(season_id).bind(fid).bind(des)
        .execute(&state.pool).await.unwrap();
    }
    // 戦争を作成し、旧盟主1の war_offer を仕込む
    let mut db = state.pool.acquire().await.unwrap();
    let war_id = crate::db::wars::declare(&mut db, season_id, 2, 4, "2026")
        .await
        .unwrap();
    drop(db);
    sqlx::query(
        "INSERT INTO war_offers(war_id, sender, recipient, expires_tick, effective_tick)
         VALUES (?, 1, 4, 100, 120)",
    )
    .bind(war_id).execute(&state.pool).await.unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 801,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 1.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Expansionist);
        rt.personalities.insert(2, profile::BotPersonality::Aggressive);
        rt.personalities.insert(3, profile::BotPersonality::Expansionist);
    }

    // 1回目: 盟主1 (100) < 強国2 (1000) の 40% → 盟主委譲が発生し、war_offers が掃除される
    let rep1 = run_step(&state).await.expect("transfer step should succeed");
    assert_eq!(rep1.strategy.alliances_transferred, 1);
    assert_eq!(rep1.strategy.alliances_kicked, 0);
    let new_leader: i64 = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE alliance_id = 1 ORDER BY designated DESC, id ASC LIMIT 1",
    )
    .fetch_one(&state.pool).await.unwrap();
    assert_eq!(new_leader, 2);
    let offer_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_offers WHERE war_id = ?")
        .bind(war_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(offer_cnt, 0);

    // 2回目: 委譲はもう不要、新盟主2 (Aggressive) が孤立した勢力3を除名し、クールダウンは付与しない
    let rep2 = run_step(&state).await.expect("kick step should succeed");
    assert_eq!(rep2.strategy.alliances_transferred, 0);
    assert_eq!(rep2.strategy.alliances_kicked, 1);
    let rem_members: Vec<i64> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members WHERE alliance_id = 1 ORDER BY faction_id",
    )
    .fetch_all(&state.pool).await.unwrap();
    assert_eq!(rem_members, vec![1, 2]);
    let cd_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 3",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(cd_cnt, 0, "除名された勢力には再加盟クールダウンを付与してはならない");
    let payload_json: String = sqlx::query_scalar(
        "SELECT payload_json FROM timelapse_events WHERE season_id = ? AND kind = 'alliance_left' AND faction_a = 3",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert!(payload_json.contains("\"reason\":\"kick\""), "payload={payload_json}");
}

#[tokio::test]
async fn debug_bot_ceasefire_proposal_can_be_rejected_by_dominant_aggressor() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100: 勢力1 (8000マス・Aggressive), 勢力2 (2000マス・Defensive)
    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..h {
        for x in 0..w {
            let fid: u16 = if y < 80 { 1 } else { 2 };
            let c = &mut board.cells[y * w + x];
            c.faction_id = fid;
            c.color_id = fid as u8;
        }
    }
    board.cells[10 * w + 10].set_core(true);
    board.cells[90 * w + 10].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "覇権A"), (2i64, "小国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    let mut db = state.pool.acquire().await.unwrap();
    crate::db::wars::declare(&mut db, season_id, 1, 2, "2026").await.unwrap();
    drop(db);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 811,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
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
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    let rep = run_step(&state).await.expect("reject step should succeed");
    assert_eq!(rep.strategy.ceasefires_proposed, 1);
    assert_eq!(rep.strategy.ceasefires_rejected, 1);
    assert_eq!(rep.strategy.ceasefires_scheduled, 0);

    let prop_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?")
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(prop_cnt, 0);
    let sched_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ?")
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(sched_cnt, 0);
}

#[tokio::test]
async fn debug_bot_campaign_joint_ceasefire_schedules_for_strained_alliance_war() {
    let state = setup_n_faction_state(4).await;
    let season_id = state.current_season_id();
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '東同盟', 100), (2, ?, '西同盟', 101)")
        .bind(season_id).bind(season_id).execute(&state.pool).await.unwrap();
    for (aid, fid, des) in [(1i64, 1i64, 1i64), (1, 2, 0), (2, 3, 1), (2, 4, 0)] {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, ?)")
            .bind(season_id).bind(aid).bind(fid).bind(des).execute(&state.pool).await.unwrap();
    }
    let mut db = state.pool.acquire().await.unwrap();
    let war_id = crate::db::wars::declare(&mut db, season_id, 1, 3, "2026").await.unwrap();
    drop(db);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 812,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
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
        for fid in 1..=4i64 {
            rt.personalities.insert(fid, profile::BotPersonality::Defensive);
        }
    }

    let rep = run_step(&state).await.expect("joint ceasefire step should succeed");
    assert_eq!(rep.strategy.ceasefires_proposed, 1);
    assert_eq!(rep.strategy.campaign_ceasefires_scheduled, 1);
    assert_eq!(rep.strategy.ceasefires_scheduled, 0);

    let sched_wars: Vec<i64> = sqlx::query_scalar(
        "SELECT war_id FROM ceasefire_schedules WHERE season_id = ?",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(sched_wars, vec![war_id]);
}

#[tokio::test]
async fn debug_bot_war_grudge_triggers_war_declare_respecting_rules() {
    // 勢力1-2(同盟), 勢力2-3(不可侵), 勢力3-4(自由隣接)
    let state = setup_n_faction_state(4).await;
    let season_id = state.current_season_id();
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '同盟A', 100)")
        .bind(season_id).execute(&state.pool).await.unwrap();
    for fid in [1i64, 2i64] {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, 1, ?, ?)")
            .bind(season_id).bind(fid).bind(if fid == 1 { 1i64 } else { 0i64 })
            .execute(&state.pool).await.unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_truces(season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (?, 2, 3, 20, '2026')")
        .bind(season_id).execute(&state.pool).await.unwrap();

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 912,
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
    // 1. 同盟(1-2)・不可侵(2-3) の因縁だけでは宣戦しない
    let blocked_req = DebugBotStepRequest {
        war_grudges: vec![(1, 2), (2, 3)],
        ..Default::default()
    };
    let rep_blocked = run_step_checked(&state, &blocked_req)
        .await
        .expect("blocked grudge step should succeed");
    assert_eq!(rep_blocked.strategy.wars_declared, 0);

    // 2. 自由隣接(3-4)の因縁は war_declare_prob=0.0 でも高確率 (0.75) で宣戦する
    let mut declared = false;
    let grudge_req = DebugBotStepRequest {
        war_grudges: vec![(1, 2), (2, 3), (3, 4)],
        ..Default::default()
    };
    for _ in 0..8 {
        let rep = run_step_checked(&state, &grudge_req)
            .await
            .expect("grudge step should succeed");
        if rep.strategy.wars_declared > 0 {
            declared = true;
            break;
        }
    }
    assert!(declared, "因縁ペア (3, 4) への宣戦が発生するべき");

    let wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ? ORDER BY faction_a, faction_b",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(wars, vec![(3, 4)]);
}

#[tokio::test]
async fn debug_bot_ceasefire_accept_clears_reverse_and_marks_notifications_read() {
    let state = setup_n_faction_state(3).await;
    let season_id = state.current_season_id();
    for fid in 1..=3i64 {
        sqlx::query(
            "INSERT OR IGNORE INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid)
        .bind(fid)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    let mut db_conn = state.pool.acquire().await.unwrap();
    crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
    crate::db::wars::declare(&mut db_conn, season_id, 2, 3, "2026").await.unwrap();
    drop(db_conn);

    // 1<->2 の双方向提案 + 通知、および別ペア 3->2 の未処理通知を仕込む
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
         VALUES (?, 1, 2, 1, '2026', 50, 60), (?, 2, 1, 2, '2026', 50, 60)",
    )
    .bind(season_id).bind(season_id).execute(&state.pool).await.unwrap();
    for (uid, target_fid) in [(2i64, 1i64), (1, 2), (2, 3)] {
        sqlx::query(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, is_read, created_at)
             VALUES (?, ?, 'ceasefire', '停戦提案', 'msg', 'ceasefire_offer', ?, 0, '2026')",
        )
        .bind(season_id).bind(uid).bind(target_fid).execute(&state.pool).await.unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 951,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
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
        rt.personalities.insert(1, profile::BotPersonality::Defensive);
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
        rt.personalities.insert(3, profile::BotPersonality::Aggressive);
    }

    // 無条件なら受諾する組でも、後から届いた逆方向の条件を消さない。
    let raw = r#"[{"kind":"disband_alliance","faction_id":1,"alliance_id":9,"alliance_name":"X"},{"kind":"alliance_ban","faction_id":1,"ticks":100}]"#;
    sqlx::query("UPDATE ceasefire_proposals SET terms_json=? WHERE from_faction_id=2")
        .bind(raw).execute(&state.pool).await.unwrap();
    let held = run_step(&state).await.unwrap();
    assert_eq!(held.strategy.ceasefires_scheduled, 0);
    let saved: Vec<String> = sqlx::query_scalar("SELECT terms_json FROM ceasefire_proposals ORDER BY id")
        .fetch_all(&state.pool).await.unwrap();
    assert_eq!(saved, vec!["[]", raw]);
    sqlx::query("UPDATE ceasefire_proposals SET terms_json='[]'").execute(&state.pool).await.unwrap();
    let rep = run_step(&state).await.expect("accept step");
    assert_eq!(rep.strategy.ceasefires_scheduled, 1);

    // 双方提案は両方消え、停戦予約は 1 件のみ
    let rem_props: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(rem_props, 0);
    let sched_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ?",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(sched_cnt, 1);

    // 1<->2 の通知は両方既読、別提案 3->2 の通知は未読を維持
    let read_12: Vec<i64> = sqlx::query_scalar(
        "SELECT is_read FROM user_notifications WHERE season_id = ? AND action_target_id IN (1, 2) ORDER BY user_id",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(read_12, vec![1, 1]);
    let read_3: i64 = sqlx::query_scalar(
        "SELECT is_read FROM user_notifications WHERE season_id = ? AND action_target_id = 3",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(read_3, 0);
}

#[tokio::test]
async fn debug_bot_ceasefire_respects_reject_cooldown_and_allows_after_expiry() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..h {
        for x in 0..w {
            let fid: u16 = if y < 80 { 1 } else { 2 };
            let c = &mut board.cells[y * w + x];
            c.faction_id = fid;
            c.color_id = fid as u8;
        }
    }
    board.cells[10 * w + 10].set_core(true);
    board.cells[90 * w + 10].set_core(true);
    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "覇権A"), (2i64, "小国B")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
        .execute(&state.pool).await.unwrap();
    }
    let mut db_conn = state.pool.acquire().await.unwrap();
    crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
    drop(db_conn);

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 952,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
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
        rt.personalities.insert(2, profile::BotPersonality::Defensive);
    }

    // 1回目: 拒絶され、ceasefire_reject_cooldown に (2, 1) が記録される
    let rep1 = run_step(&state).await.expect("first reject");
    assert_eq!(rep1.strategy.ceasefires_proposed, 1);
    assert_eq!(rep1.strategy.ceasefires_rejected, 1);
    assert!(state.ceasefire_reject_cooldown.contains_key(&(2, 1)));

    // 2回目: クールダウン直後は再提案しない
    let rep2 = run_step(&state).await.expect("cooldown active");
    assert_eq!(rep2.strategy.ceasefires_proposed, 0);

    // クールダウン期限切れ相当にすると再提案できる
    state.ceasefire_reject_cooldown.insert(
        (2, 1),
        Instant::now()
            - std::time::Duration::from_secs(crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS + 1),
    );
    let rep3 = run_step(&state).await.expect("after cooldown");
    assert_eq!(rep3.strategy.ceasefires_proposed, 1);
    assert_eq!(rep3.strategy.ceasefires_rejected, 1);
}

#[tokio::test]
async fn debug_bot_alliance_transfer_and_kick_emit_user_notifications() {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let w = 100usize;
    let h = 100usize;
    let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
    for y in 0..10 {
        for x in 0..10 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 1;
            c.color_id = 1;
        }
    }
    for y in 0..50 {
        for x in 10..30 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 2;
            c.color_id = 2;
        }
    }
    for y in 80..90 {
        for x in 80..90 {
            let c = &mut board.cells[y * w + x];
            c.faction_id = 3;
            c.color_id = 3;
        }
    }
    board.cells[0].set_core(true);
    board.cells[25 * w + 20].set_core(true);
    board.cells[85 * w + 85].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "盟主A"), (2, "強国B"), (3, "孤立C")] {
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
    sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '北方同盟', 100)")
        .bind(season_id).execute(&state.pool).await.unwrap();
    for (fid, des) in [(1i64, 1i64), (2, 0), (3, 0)] {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, 1, ?, ?)")
            .bind(season_id).bind(fid).bind(des).execute(&state.pool).await.unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 953,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 1.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );
    {
        let mut rt = state.debug_bot.lock();
        rt.personalities.insert(1, profile::BotPersonality::Expansionist);
        rt.personalities.insert(2, profile::BotPersonality::Aggressive);
        rt.personalities.insert(3, profile::BotPersonality::Expansionist);
    }

    // 1回目: 盟主委譲通知が新盟主メンバー (uid=2) に保存される
    let rep1 = run_step(&state).await.expect("transfer step");
    assert_eq!(rep1.strategy.alliances_transferred, 1);
    let t_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = ? AND user_id = 2",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(t_titles, vec!["盟主交代".to_string()]);

    // 2回目: 除名通知が除名勢力メンバー (uid=3) に保存され、クールダウンは付かない
    let rep2 = run_step(&state).await.expect("kick step");
    assert_eq!(rep2.strategy.alliances_kicked, 1);
    let k_titles: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM user_notifications WHERE season_id = ? AND user_id = 3",
    )
    .bind(season_id).fetch_all(&state.pool).await.unwrap();
    assert_eq!(k_titles, vec!["同盟除名".to_string()]);
    let cd_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 3",
    )
    .bind(season_id).fetch_one(&state.pool).await.unwrap();
    assert_eq!(cd_cnt, 0);
}

#[tokio::test]
async fn debug_bot_diplomacy_event_tick_captured_after_ceasefires_not_before() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    // 同じ盤面・設定で「境界をまたがない対照」と「停戦ステップ後に境界をまたぐケース」を比較する。
    for cross_boundary in [false, true] {
        let state = setup_multi_faction_state().await;
        // 自動Tick境界の進行を検証するため phase_override を外し、開催期間内の固定時刻を使う
        *state.phase_override.write() = None;
        let season_id = state.current_season_id();
        let rules = state.current_game_rules();
        let interval_secs = i64::from(rules.tick_interval_minutes.max(1)) * 60;
        let base_time = crate::season::cycle_start_utc(
            state.current_cycle_id(),
            state.current_schedule(),
        ) + chrono::Duration::seconds(interval_secs);
        let before_tick = state.tick_number_at(base_time);
        let after_time = base_time + chrono::Duration::seconds(interval_secs);
        let after_tick = state.tick_number_at(after_time);
        assert!(
            after_tick > before_tick,
            "fixed clocks must straddle an automatic tick boundary: before={before_tick}, after={after_tick}"
        );

        // membership_clock の ticks を表示用 Tick と明確に別値へ設定し、混同されないことも確認する。
        sqlx::query("UPDATE membership_clock SET ticks = 99 WHERE id = 1")
            .execute(&state.pool)
            .await
            .unwrap();

        // 1 と 2 が共通の敵 3 と交戦中 -> 同盟結成イベントが保存される。
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
                .await
                .unwrap();
            crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
                .await
                .unwrap();
        }

        let summary = {
            let board = state.board.read();
            strategy::BoardSummary::from_board(&board)
        };
        let config = DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 101,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 1.0,
            alliance_join_prob: 0.0,
            alliance_leave_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        };
        let personalities = std::collections::HashMap::new();
        let mut rng = profile::BotRng::new(101);
        let mut report = strategy::StrategyStepReport::default();

        let calls = Arc::new(AtomicUsize::new(0));
        let crossed = Arc::new(AtomicBool::new(cross_boundary));
        let calls_c = Arc::clone(&calls);
        let crossed_c = Arc::clone(&crossed);
        let state_ref = &state;

        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let empty_economy = std::collections::HashMap::new();
        let empty_points = std::collections::HashMap::new();
        strategy::run_dynamic_diplomacy_step_with_ev_tick(
            &state,
            &mut tx,
            season_id,
            &summary,
            &empty_economy,
            &empty_points,
            &config,
            &personalities,
            &mut rng,
            &[],
            &mut report,
            move || {
                calls_c.fetch_add(1, Ordering::SeqCst);
                let now = if crossed_c.load(Ordering::SeqCst) {
                    after_time
                } else {
                    base_time
                };
                state_ref.tick_number_at(now)
            },
        )
        .await
        .expect("dynamic diplomacy step should succeed");
        tx.commit().await.unwrap();

        assert_eq!(calls.load(Ordering::SeqCst), 1, "event tick must be sampled once");
        assert_eq!(report.alliances_formed, 1);

        let expected_tick = i64::from(if cross_boundary { after_tick } else { before_tick });
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT kind, tick_number FROM timelapse_events
             WHERE season_id = ? AND kind IN ('alliance_formed', 'alliance_joined')
             ORDER BY id ASC",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert!(!rows.is_empty(), "expected alliance timelapse events");
        for (kind, tick_number) in rows {
            assert_ne!(tick_number, 99, "event tick must not use membership_clock ticks ({kind})");
            assert_eq!(
                tick_number, expected_tick,
                "cross_boundary={cross_boundary}: {kind} recorded unexpected tick"
            );
        }
    }
}

#[tokio::test]
async fn bot_does_not_auto_join_alliance_led_by_online_human() {
    let state = setup_test_state().await;
    let season_id = state.current_season_id();

    for (fid, name, leader_uid) in [(1i64, "人間盟主A", 1i64), (2, "未所属BotB", 2), (3, "共通敵C", 3)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(name)
        .bind(fid)
        .bind(leader_uid)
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
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, ?, '人間同盟', 1)")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated) VALUES (?, 1, 1, 1)")
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 3, "2026").await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 2, 3, "2026").await.unwrap();
    }

    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 42,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 0.0,
            alliance_prob: 0.0,
            alliance_join_prob: 1.0,
            alliance_leave_prob: 0.0,
            alliance_manage_prob: 0.0,
            protectorate_prob: 0.0,
            protectorate_release_prob: 0.0,
            diplomacy_interval_steps: 1,
            max_tactical_actions_per_step: 0,
            ..Default::default()
        },
    );

    // 盟主Aのリーダー(uid=1)がオンライン中の場合、Bは自動加入しない
    let mgen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state.ws_user_counts.insert((mgen, 1), 1);
    let rep_online = run_step(&state).await.expect("online leader step");
    assert_eq!(rep_online.strategy.alliances_joined, 0);
    let joined_while_online: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alliance_members WHERE season_id = ? AND alliance_id = 1 AND faction_id = 2",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(joined_while_online, 0);

    // 盟主Aがオフラインに戻ると既存の加入判断で加入できる
    state.ws_user_counts.remove(&(mgen, 1));
    let rep_offline = run_step(&state).await.expect("offline leader step");
    assert_eq!(rep_offline.strategy.alliances_joined, 1);
    let joined_after_offline: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM alliance_members WHERE season_id = ? AND alliance_id = 1 AND faction_id = 2",
    )
    .bind(season_id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(joined_after_offline, 1);
}

#[tokio::test]
async fn bot_campaign_ceasefire_accepts_actual_sender_only() {
    for both in [false,true] {
    let state = setup_n_faction_state(4).await;
    let season_id = state.current_season_id();
    let mut db=state.pool.acquire().await.unwrap();
    for sql in ["INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'東',100)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,4)",
        "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')"] {
        sqlx::query(sql).execute(&mut *db).await.unwrap();
    }
    let war=crate::db::wars::declare(&mut db,season_id,1,2,"2026").await.unwrap();
    for sender in 2..=3 {
        if !both && sender==2 {
            sqlx::query("INSERT INTO ceasefire_cooldowns VALUES(1,?,1,2,100),(1,?,2,1,100)").bind(war).bind(war).execute(&mut *db).await.unwrap();
        } else {
            sqlx::query("INSERT INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(?,?,1,10,11)").bind(war).bind(sender).execute(&mut *db).await.unwrap();
        }
    }
    drop(db);
    update_config(
        &state,
        DebugBotConfig {
            mode: DebugBotMode::Full,
            seed: 812,
            war_declare_prob: 0.0,
            ally_join_prob: 0.0,
            ceasefire_prob: 1.0,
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
        for fid in 1..=4i64 {
            rt.personalities.insert(fid, profile::BotPersonality::Defensive);
        }
    }

    let rep = run_step(&state).await.expect("joint ceasefire step should succeed");

    assert_eq!(rep.strategy.campaign_ceasefires_scheduled,if both {2} else {1});
    sqlx::query("UPDATE membership_clock SET ticks=10").execute(&state.pool).await.unwrap();
    state.execute_hourly_tick(true).await.unwrap();
    let remaining:Vec<i64>=sqlx::query_scalar("SELECT faction_b FROM diplomacy_wars WHERE war_id=?").bind(war).fetch_all(&state.pool).await.unwrap();
    assert_eq!(remaining,if both {vec![]} else {vec![2]});
    }
}

#[tokio::test]
async fn late_allies_bot_commits_joint_port_recovery_without_tactics() {
    let state = setup_multi_faction_state().await;
    state.game_rules.write().supply_cut_abandon_ticks = 10;
    let season = state.current_season_id();
    sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,?,'X',1)")
        .bind(season).execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(?1,1,1),(?1,1,2)")
        .bind(season).execute(&state.pool).await.unwrap();
    crate::db::wars::declare(&mut *state.pool.acquire().await.unwrap(),season,3,1,"2026").await.unwrap();
    {
        let mut b=state.board.write();
        for i in [505,506,507,605,606,607,705,706,707,406] {
            let fid=if i==606 {4} else if i==406 {1} else {3};
            b.cells[i].faction_id=fid;
            b.cells[i].color_id=fid as u8;
            b.cells[i].layers=1;
            b.cells[i].set_core(i==406);
        }
        b.cells[506]=Default::default();
        b.cells[506].terrain=0;
        b.clear_terrain_topology();
        let chunks: Vec<_>=(0..b.total_chunks).collect();
        b.mark_index_dirty_ids(&chunks);
        b.cell_encirclement.insert(606,crate::board::CellEncirclement{owner_faction_id:4,ticks:9});
    }
    sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(?,606,4,9)")
        .bind(season).execute(&state.pool).await.unwrap();
    update_config(&state,DebugBotConfig {
        mode:DebugBotMode::Full, seed:202, war_declare_prob:0.0, ally_join_prob:0.0,
        ceasefire_prob:0.0, alliance_prob:0.0, alliance_join_prob:1.0, alliance_leave_prob:0.0,
        diplomacy_interval_steps:1, max_tactical_actions_per_step:0, ..Default::default()
    });
    let step=run_step(&state).await.unwrap();
    assert_eq!(step.strategy.alliances_joined,1);
    assert!(step.strategy.defense_started);
    assert!(crate::db::wars::load_pairs(&state.pool,season).await.unwrap().contains(&(3,4)));
    assert!(!state.board.read().cell_encirclement.contains_key(&606));
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM cell_encirclement WHERE cell_idx=606")
        .fetch_one(&state.pool).await.unwrap(),0);
}

#[tokio::test]
async fn debug_bot_alliance_join_notifies_existing_members_only_and_respects_rollback() {
    let state = setup_n_faction_state(4).await;
    let season = state.current_season_id();
    // 1: Bot盟主A, 2: 一般加盟国B, 3: 新規加盟Bot C, 4: 外部D
    for fid in 1i64..=4 {
        sqlx::query(
            "INSERT OR IGNORE INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (?, ?, 0, '2026', 0, 0)",
        )
        .bind(fid).bind(fid).execute(&state.pool).await.unwrap();
    }
    let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, 'Bot同盟', 1)")
        .bind(season).execute(&state.pool).await.unwrap().last_insert_rowid();
    for (fid, des) in [(1i64, 1i64), (2i64, 0i64)] {
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, ?)")
            .bind(season).bind(aid).bind(fid).bind(des).execute(&state.pool).await.unwrap();
    }

    // 1) TX ロールバック時は DB に通知が残らない
    {
        let mut tx = state.pool.begin().await.unwrap();
        let (inserted, _) = crate::api::insert_alliance_join_notices_in_tx(
            &mut tx, season, aid, 3, None,
        ).await.unwrap();
        assert_eq!(inserted.len(), 2);
        tx.rollback().await.unwrap();
    }
    let after_rollback: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM user_notifications WHERE title='同盟加盟'")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(after_rollback, 0);

    // 2) Bot途中加盟コミット時は A(1), B(2) に各1件保存され、C(3), D(4) には保存されない
    {
        let mut tx = state.pool.begin().await.unwrap();
        let (inserted, _) = crate::api::insert_alliance_join_notices_in_tx(
            &mut tx, season, aid, 3, None,
        ).await.unwrap();
        assert_eq!(inserted.len(), 2);
        tx.commit().await.unwrap();
    }
    for (uid, expected) in [(1i64, 1i64), (2, 1), (3, 0), (4, 0)] {
        let cnt: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM user_notifications WHERE user_id=? AND kind='faction' AND title='同盟加盟'")
            .bind(uid).fetch_one(&state.pool).await.unwrap();
        assert_eq!(cnt, expected, "user_id={uid}");
    }
}

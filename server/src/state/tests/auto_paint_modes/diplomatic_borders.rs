use super::*;

#[derive(Clone, Copy, Debug)]
enum Relation {
    Alliance,
    Suzerain,
    Subject,
    FellowSubjects,
    IndirectSubject,
    JointWar,
}

#[derive(Clone, Copy, Debug)]
enum Scenario {
    Capped,
    Mixed,
    FriendlyOnly,
    Defend,
    Targeted,
}

async fn check_border(relation: Relation, scenario: Scenario, expected: ([u8; 2], i64)) {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    // 左右の自領はともに勢力2と接する。右だけが第三国にも接する配置では、
    // 右を上限にしても国境自体は残るため、拡張先枯渇時の防衛には移行しない。
    let third_x = if matches!(
        scenario,
        Scenario::Capped | Scenario::Mixed | Scenario::Defend | Scenario::Targeted
    ) {
        12
    } else {
        30
    };
    let cells = [
        (10, 10, 1),
        (11, 10, 1),
        (10, 9, 2),
        (third_x, 10, 3),
        (40, 40, 4),
        (35, 35, 5),
    ];
    let mut terrain = vec![0; 50 * 50];
    for (x, y, _) in cells {
        terrain[y * 50 + x] = 1;
    }
    let mut board = Board::from_terrain(50, 50, &terrain);
    for (x, y, fid) in cells {
        let idx = board.idx(x, y);
        let cell = &mut board.cells[idx];
        cell.faction_id = fid;
        cell.color_id = fid as u8;
        cell.layers = if fid == 4 {
            10
        } else if x == 11 && matches!(scenario, Scenario::Capped) {
            2
        } else {
            1
        };
        cell.set_core(true);
    }

    for fid in 1..=5_i64 {
        let size = if fid == 1 { 2 } else { 1 };
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count,
             core_count, ever_had_territory, initial_core_used, allow_auto_paint, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 1, ?, 1, ?)",
        )
        .bind(fid)
        .bind(format!("F{fid}"))
        .bind(fid)
        .bind(fid)
        .bind(size)
        .bind(size)
        .bind(size)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                     VALUES (?, ?, 'h', 4, ?, ?)",
        )
        .bind(fid)
        .bind(format!("U{fid}"))
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)",
        )
        .bind(fid)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let mode = if matches!(scenario, Scenario::Targeted) {
        "targeted"
    } else {
        "all"
    };
    let strategy = if matches!(scenario, Scenario::Defend) {
        "defend"
    } else {
        "default"
    };
    sqlx::query(
        r#"UPDATE users SET auto_paint_enabled=1, auto_paint_reserve_ap=0, auto_paint_target_layers=2,
           auto_paint_mode=?, auto_paint_strategy=?,
           auto_paint_targets='{"alliance_support":false,"cells":[{"x":10,"y":10}]}' WHERE id=1"#,
    )
    .bind(mode).bind(strategy).execute(&pool).await.unwrap();

    match relation {
        Relation::Alliance => {
            sqlx::query(
                "INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'A', 1)",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated)
                         VALUES (1, 1, 1, 1), (1, 1, 2, 0)",
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        Relation::JointWar => {
            // 同じ陣営で参戦中でも、同盟席・直接保護関係はない。敵中核は予算外。
            sqlx::query("INSERT INTO campaigns (id, season_id, started_at) VALUES (1, 1, ?)")
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO war_members (war_id, fid, name, attacking, joined) VALUES
                         (1, 1, 'F1', 1, 1), (1, 2, 'F2', 1, 1), (1, 4, 'F4', 0, 1)",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id)
                         VALUES (1, 1, 4, 1, ?, 1), (1, 2, 4, 2, ?, 1)")
                .bind(&now).bind(&now).execute(&pool).await.unwrap();
        }
        _ => {
            let pairs: &[(i64, i64)] = match relation {
                Relation::Suzerain => &[(1, 2)],
                Relation::Subject => &[(2, 1)],
                Relation::FellowSubjects => &[(5, 1), (5, 2)],
                Relation::IndirectSubject => &[(1, 5), (5, 2)],
                _ => unreachable!(),
            };
            for &(suzerain, subject) in pairs {
                sqlx::query("INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                             VALUES (1, ?, ?, ?)")
                    .bind(suzerain).bind(subject).bind(&now).execute(&pool).await.unwrap();
            }
        }
    }

    // 混在ケースは戦時Tickの共有支援情報、上限ケースは平時の自動塗り内での読込を通す。
    if matches!(scenario, Scenario::Mixed) && !matches!(relation, Relation::JointWar) {
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at)
                     VALUES (1, 1, 4, ?)",
        )
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let state = AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.ap_config.write().refill_min = 0;
    state.ap_config.write().refill_max = 0;
    state.cost_config.write().reinforce_cost = 1;
    state.game_rules.write().max_layers = 10;
    state.game_rules.write().encirclement_capture_ticks = 10;
    state.execute_hourly_tick(false).await.unwrap();

    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let board = state.board.read();
    let layers = [10, 11].map(|x| board.cells[board.idx(x, 10)].layers);
    assert_eq!((layers, 4 - ap), expected, "{relation:?} {scenario:?}");
    for (x, y, fid) in cells {
        let cell = board.cells[board.idx(x, y)];
        assert_eq!(cell.faction_id, fid, "{relation:?} {scenario:?} ({x},{y})");
        if fid != 1 {
            assert_eq!(cell.layers, if fid == 4 { 10 } else { 1 });
        }
    }
}

#[tokio::test]
async fn direct_relations_exclude_only_friendly_cells() {
    for relation in [Relation::Alliance, Relation::Suzerain, Relation::Subject] {
        check_border(relation, Scenario::Capped, ([1, 2], 0)).await;
        check_border(relation, Scenario::Mixed, ([1, 2], 1)).await;
    }
}

#[tokio::test]
async fn indirect_protection_and_joint_war_do_not_exclude_borders() {
    for relation in [
        Relation::FellowSubjects,
        Relation::IndirectSubject,
        Relation::JointWar,
    ] {
        check_border(relation, Scenario::Mixed, ([2, 2], 2)).await;
    }
}

#[tokio::test]
async fn friendly_borders_allow_defense_and_targeted_paint() {
    check_border(Relation::Alliance, Scenario::FriendlyOnly, ([2, 2], 2)).await;
    check_border(Relation::Suzerain, Scenario::Defend, ([2, 2], 2)).await;
    check_border(Relation::Subject, Scenario::Targeted, ([2, 1], 1)).await;
}

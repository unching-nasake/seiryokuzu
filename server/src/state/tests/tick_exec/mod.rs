use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

mod conditional_ceasefire;
mod core_and_extinction;
mod notifications_and_chunks;
mod phase_and_logs;
mod settlement_and_loot;

async fn state_with_expiring_alliance_truce() -> AppState {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (idx_x, fid) in [(10usize, 1u16), (20, 2), (30, 3), (40, 4)] {
        let idx = board.idx(idx_x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = fid as u8;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let now = Utc::now().to_rfc3339();
    for (fid, name) in [(1i64, "AttackerA"), (2, "DefenderB"), (3, "AllyC"), (4, "Other")] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (?, 1, ?, ?, ?, 1, 1, 1, ?)",
        )
        .bind(fid).bind(name).bind(fid).bind(fid).bind(&now)
        .execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 10, ?, ?)",
        )
        .bind(fid).bind(format!("u{}", fid)).bind(fid).bind(&now)
        .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid).bind(fid).bind(&now)
            .execute(&pool).await.unwrap();
    }
    // 勢力2と勢力3が同盟1に所属
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'DefAlliance', 2)")
        .execute(&pool).await.unwrap();
    for (seat_id, fid, designated) in [(1i64, 2i64, 1i64), (2, 3, 0)] {
        sqlx::query("INSERT INTO alliance_members (id, season_id, alliance_id, faction_id, designated) VALUES (?, 1, 1, ?, ?)")
            .bind(seat_id).bind(fid).bind(designated).execute(&pool).await.unwrap();
    }
    // 戦争 #1: 攻撃側1 vs 防衛側2（同盟1）。勢力3は不可侵(残1Tick)により war_wait 待機中。
    sqlx::query("INSERT INTO campaigns (id, season_id, started_at) VALUES (1, 1, ?)")
        .bind(&now).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, attacking, joined, seat) VALUES
         (1, 1, 'AttackerA', 1, 1, NULL),
         (1, 2, 'DefenderB', 0, 1, 1),
         (1, 3, 'AllyC', 0, 1, 2)",
    )
    .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES (1, 1, 2, 1, ?, 1)",
    )
    .bind(&now).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO war_wait (war_id, attacker, defender) VALUES (1, 1, 3)")
        .execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 3, 1, ?)",
    )
    .bind(&now).execute(&pool).await.unwrap();
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().ceasefire_duration_ticks = 20;
    state
}

async fn setup_conditional_ceasefire_state() -> AppState {
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let set_cell = |b: &mut Board, x: usize, y: usize, fid: u16, color: u8, core: bool, painter: u32| {
        let idx = b.idx(x, y);
        b.cells[idx].faction_id = fid;
        b.cells[idx].color_id = color;
        b.cells[idx].layers = 2;
        b.cells[idx].set_core(core);
        b.cell_development[idx] = 1;
        b.cell_painters[idx] = painter;
    };
    // A(1): (5..=8, 5), 中核 (5,5)
    set_cell(&mut board, 5, 5, 1, 1, true, 1);
    set_cell(&mut board, 6, 5, 1, 1, false, 1);
    set_cell(&mut board, 7, 5, 1, 1, false, 1);
    set_cell(&mut board, 8, 5, 1, 1, false, 1);
    // B(2): (9..=12, 5), 中核 (12,5)
    set_cell(&mut board, 9, 5, 2, 2, false, 2);
    set_cell(&mut board, 10, 5, 2, 2, false, 2);
    set_cell(&mut board, 11, 5, 2, 2, false, 2);
    set_cell(&mut board, 12, 5, 2, 2, true, 2);
    // D(3): B の保護国
    set_cell(&mut board, 20, 20, 3, 3, true, 3);

    let state = AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    for (id, name, color, terr, core) in [
        (1i64, "A", 1i64, 4i64, 1i64),
        (2, "B", 2, 4, 1),
        (3, "D", 3, 1, 1),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
             VALUES (?, ?, 'h', 100, ?, '2026')",
        )
        .bind(id)
        .bind(format!("u{id}"))
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at)
             VALUES (?, 1, ?, ?, ?, ?, ?, 0, 1, '2026')",
        )
        .bind(id)
        .bind(name)
        .bind(color)
        .bind(id)
        .bind(terr)
        .bind(core)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, '2026')")
            .bind(id)
            .bind(id)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, '2026')")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 2, 3, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    state
}

impl AppState {
    pub(crate) fn migration_tick_fixture(pool: sqlx::SqlitePool) -> Self {
        let state = Self::new(test_config(), pool, Board::from_terrain(50, 50, &[1; 2500]),
            MapGenParams::default_with_seed(1), 1);
        *state.phase_override.write() = Some(SeasonPhase::Active);
        state
    }
}

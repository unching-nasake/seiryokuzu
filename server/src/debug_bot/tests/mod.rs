use super::*;
use crate::board::Board;
use crate::config::Config;
use crate::db;
use crate::map_gen::MapGenParams;
use std::path::PathBuf;

mod alliance_and_diplomacy;
mod ap_strategy;
mod core_and_tactics;
mod economy_and_dev;

async fn setup_test_state() -> AppState {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100 陸地盤面で勢力 1 (左半分) と勢力 2 (右半分) を隣接配置
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for y in 0..100 {
        for x in 0..100 {
            let cell = &mut board.cells[y * 100 + x];
            if x < 50 {
                cell.faction_id = 1;
                cell.color_id = 1;
                if x == 49 && y == 50 {
                    cell.set_core(true);
                }
            } else {
                cell.faction_id = 2;
                cell.color_id = 2;
                if x == 52 && y == 50 {
                    cell.set_core(true);
                }
            }
        }
    }
    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    state
}

async fn setup_multi_faction_state() -> AppState {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    // 100x100 陸地盤面に 4 勢力を配置:
    //   勢力1: 左上 (x<50, y<50)
    //   勢力2: 左下 (x<50, y>=50)  ※勢力1と隣接
    //   勢力3: 右上 (x>=50, y<50)  ※勢力1と隣接
    //   勢力4: 右下 (x>=50, y>=50) ※勢力2・3と隣接
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for y in 0..100 {
        for x in 0..100 {
            let fid: u16 = match (x < 50, y < 50) {
                (true, true) => 1,
                (true, false) => 2,
                (false, true) => 3,
                (false, false) => 4,
            };
            let cell = &mut board.cells[y * 100 + x];
            cell.faction_id = fid;
            cell.color_id = fid as u8;
        }
    }
    board.cells[25 * 100 + 25].set_core(true);
    board.cells[75 * 100 + 25].set_core(true);
    board.cells[25 * 100 + 75].set_core(true);
    board.cells[75 * 100 + 75].set_core(true);

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for (fid, name) in [(1i64, "王国A"), (2, "帝国B"), (3, "覇権C"), (4, "共和国D")] {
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
    state
}

async fn setup_n_faction_state(n: i64) -> AppState {
    let pool = db::init_memory_db().await.unwrap();
    let mut cfg = Config::from_env();
    cfg.dev_mode = true;
    cfg.static_dir = PathBuf::new();

    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let band = (100 / n.max(1)) as usize;
    for i in 0..n {
        let fid = (i + 1) as u16;
        let x0 = (i as usize) * band;
        let x1 = if i + 1 == n { 100 } else { x0 + band };
        for y in 0..100 {
            for x in x0..x1 {
                let cell = &mut board.cells[y * 100 + x];
                cell.faction_id = fid;
                cell.color_id = (fid % 250) as u8;
            }
        }
        board.cells[50 * 100 + (x0 + (x1 - x0) / 2)].set_core(true);
    }

    let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
    *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
    let season_id = state.current_season_id();
    for fid in 1..=n {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
             VALUES (?, ?, ?, ?, ?, 0, '2026')",
        )
        .bind(fid)
        .bind(season_id)
        .bind(format!("勢力{fid}"))
        .bind(fid % 250)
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
    state
}

fn state_cost_cfg_default() -> crate::board::CostConfig {
    crate::board::CostConfig::default()
}

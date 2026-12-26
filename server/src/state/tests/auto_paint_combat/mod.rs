use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

mod encirclement_discount;
mod extinction_and_notifications;
mod joint_defense_and_candidates;
mod overseas_and_ports;

async fn overseas_paint_state(mode: &str, board: Board) -> AppState {
    let pool = init_memory_db().await.unwrap();
    let targets = serde_json::json!({
        "rects": [{"x1": 0, "y1": 0, "x2": board.width - 1, "y2": board.height - 1}]
    });
    let state = AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1);
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_auto_paint, created_at)
                 VALUES (1, 1, 'A', 1, 1, 1, '2026'), (2, 1, 'B', 2, 2, 0, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at)
                 VALUES (1, 1, 2, 2, '2026')")
        .execute(&state.pool).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled,
                 auto_paint_reserve_ap, auto_paint_mode, auto_paint_strategy, auto_paint_target_layers, auto_paint_targets, created_at)
                 VALUES (1, 'sailor', 'h', 1, 1, 1, 0, ?, 'invade', 1, ?, '2026')")
        .bind(mode).bind(targets.to_string()).execute(&state.pool).await.unwrap();
    state
}

async fn setup_joint_defense(tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>) {
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
                 VALUES (3, 1, 'Ally', 3, 3, '2026')")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, '連合', 2)")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 1, 1), (1, 1, 3)")
        .execute(&mut **tx).await.unwrap();
    sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=2")
        .execute(&mut **tx).await.unwrap();
    crate::db::wars::declare(tx, 1, 2, 1, "2026").await.unwrap();
}

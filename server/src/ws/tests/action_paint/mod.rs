use super::super::{action::*, batch_log::*};
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::{begin_immediate, init_memory_db};
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, PaintCondition, WarConfirm, AP_UNCHANGED, STATUS_ERROR, STATUS_OK, STATUS_WAR_CONFIRM};
use crate::season::SeasonPhase;
use crate::state::AppState;
use axum::body::Bytes;
use chrono::Utc;
use sqlx::Row;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Notify};

mod alliance_and_batch;
mod core_and_extinction;
mod enclave_and_protection;
mod painter_and_persistence;
mod supply_reads;
mod war_confirm_and_logs;

async fn setup_alliance_paint() -> AppState {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1(10,10) と 勢力2(11,10, 唯一の中核) を隣接配置。勢力3は勢力1の同盟国。
    // 勢力4(20,10, 唯一の中核) と 勢力5(30,10) は同盟国（勢力1の別拠点(19,10)から勢力4を初撃滅亡させても戦役が残るケース用）
    for (x, fid, cid) in [
        (10usize, 1u16, 1u8),
        (11, 2, 2),
        (15, 3, 3),
        (19, 1, 1),
        (20, 4, 4),
        (30, 5, 5),
    ] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = cid;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    for (uid, name, fid, terr, cores) in [
        (1i64, "cta_u1", 1i64, 2i64, 2i64),
        (2, "cta_u2", 2, 1, 1),
        (3, "cta_u3", 3, 1, 1),
        (4, "cta_u4", 4, 1, 1),
        (5, "cta_u5", 5, 1, 1),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 100, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (?, 1, ?, ?, ?, ?, ?, ?, 1)",
        )
        .bind(fid)
        .bind(format!("CtaF{}", fid))
        .bind(fid)
        .bind(uid)
        .bind(&now)
        .bind(terr)
        .bind(cores)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)")
            .bind(fid)
            .bind(uid)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 攻撃側同盟 (1, 3) と 防衛側同盟 (4, 5) を作成
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'AtkAlly', 10), (2, 1, 'DefAlly', 20)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members (alliance_id, season_id, faction_id, designated) VALUES (1, 1, 1, 1), (1, 1, 3, 0), (2, 1, 4, 1), (2, 1, 5, 0)")
        .execute(&state.pool)
        .await
        .unwrap();

    state
}

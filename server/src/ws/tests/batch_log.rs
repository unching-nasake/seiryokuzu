use super::super::batch_log::*;
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::init_memory_db;
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, WarConfirm, STATUS_OK};
use crate::season::SeasonPhase;
use crate::state::AppState;
use chrono::Utc;
use sqlx::Row;

#[tokio::test]
async fn batch_paint_aggregates_multiple_cells_into_single_log_with_highlight_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    let idx_enemy = board.idx(12, 10);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].color_id = 10;
    board.cells[idx_enemy].layers = 1;
    board.mark_chunk_dirty(12, 10);

    let idx_enemy_core = board.idx(25, 25);
    board.cells[idx_enemy_core].faction_id = 2;
    board.cells[idx_enemy_core].color_id = 10;
    board.cells[idx_enemy_core].layers = 1;
    board.cells[idx_enemy_core].set_core(true);
    board.mark_chunk_dirty(25, 25);

    let state = std::sync::Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'batch_u', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '集約国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '対象国', 10, 2, 100, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut rx_ev = state.broadcast_tx.subscribe();
    let mut active_batch: Option<ActivePaintBatch> = None;

    // 空き地 (11, 10) -> 重ね塗り (10, 10) -> 敵領土奪取 (12, 10) を同一バッチで実行
    for (x, y) in [(11u16, 10u16), (10u16, 10u16), (12u16, 10u16)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.expect("バッチ処理中は遅延ログが返るべきです");
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(1, log));
        }
    }

    // フラッシュ前は territory ログがまだ DB に存在しないこと
    let pre_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE user_id = 1 AND category = 'territory'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(pre_cnt, 0);

    use super::super::connection::{finalize_connection_batch, WsConnectionGuard};
    use std::sync::atomic::Ordering;
    let guard = WsConnectionGuard::try_reserve(&state, "127.0.0.1".into()).unwrap();
    let gate = state.season_lifecycle_lock.write().await;
    let mut finish = Box::pin(finalize_connection_batch(guard, &mut active_batch));
    tokio::select! {
        biased;
        _ = &mut finish => panic!("履歴の確定前に終了"),
        _ = tokio::task::yield_now() => {}
    }
    state.trigger_shutdown();
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 0);
    assert_eq!(state.ws_finalizing.load(Ordering::Acquire), 1);
    use crate::runtime::lifecycle::ws_shutdown_timed_out;
    assert!(ws_shutdown_timed_out(&state, std::time::Duration::ZERO).await);
    drop(gate);
    finish.await;
    assert!(!ws_shutdown_timed_out(&state, std::time::Duration::ZERO).await);
    assert_eq!(state.ws_finalizing.load(Ordering::Acquire), 0);
    assert!(active_batch.is_none());

    let rows = sqlx::query(
        "SELECT target_faction_id, summary, highlight_cells FROM player_logs WHERE user_id = 1 AND category = 'war'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "複数選択の行動ログは1件に集約されるべきです");
    let summary: String = rows[0].get("summary");
    let target_fid: i64 = rows[0].get("target_faction_id");
    let hl_raw: Option<String> = rows[0].get("highlight_cells");
    assert_eq!(target_fid, 2);
    assert!(summary.contains("3マス塗り") && !summary.contains("複数選択で"), "summary={}", summary);
    assert!(summary.contains("対象国"), "summary={}", summary);
    assert!(summary.contains("重ね塗り1回"), "summary={}", summary);
    assert!(!summary.contains("(11, 10)"), "集約ログに個別座標を含めないこと: {}", summary);

    let hl_cells: Vec<[u16; 2]> =
        serde_json::from_str(hl_raw.as_deref().expect("highlight_cells が保存されるべき")).unwrap();
    assert_eq!(hl_cells, vec![[11, 10], [10, 10], [12, 10]]);

    let mut saw_logs_updated = false;
    while let Ok(frame) = rx_ev.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            if let Ok(ev) = serde_json::from_slice::<serde_json::Value>(&frame[1..]) {
                if ev["type"] == "logs_updated" {
                    saw_logs_updated = true;
                }
            }
        }
    }
    assert!(!saw_logs_updated, "単セル塗抹と揃えてバッチフラッシュ時に全体 logs_updated を配信しないこと");
}

#[tokio::test]
async fn batch_paint_single_success_falls_back_to_single_coord_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'single_u', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '単発国', 5, 1, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (reply, deferred) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let mut active_batch = Some(ActivePaintBatch::from_first(7, deferred.unwrap()));
    flush_active_batch(&state, &mut active_batch).await;

    let row = sqlx::query(
        "SELECT summary, highlight_cells FROM player_logs WHERE user_id = 1 AND category = 'territory'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let summary: String = row.get("summary");
    let hl: Option<String> = row.get("highlight_cells");
    assert_eq!(summary, "(11,10) 空き地 (-1 AP)");
    assert!(hl.is_none(), "1マスのみの場合は単セル形式（highlight_cells=NULL）になるべきです");
}

#[tokio::test]
async fn batch_paint_keeps_war_and_extinction_logs_independent_and_flushes_on_switch() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);

    let idx_enemy = board.idx(12, 10);
    board.cells[idx_enemy].faction_id = 2;
    board.cells[idx_enemy].color_id = 10;
    board.cells[idx_enemy].layers = 1;
    board.cells[idx_enemy].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'war_batch_u', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '滅亡国', 10, 2, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut active_batch: Option<ActivePaintBatch> = None;

    // 空き地 (11, 10) -> 開戦同時滅亡 (12, 10)
    for (x, y, confirm_war) in [(11u16, 10u16, false), (12u16, 10u16, true)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: confirm_war.then_some(WarConfirm::new(2, 1, u16::MAX).with_scope(crate::db::wars::compute_war_scope_version(&[2], &[]))), expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(10, log));
        }
    }

    // BATCH_END なしでも、別バッチへの切替（または通常操作前のフラッシュ）で前バッチが記録される
    assert!(active_batch.as_ref().is_some_and(|b| b.batch_id != 11));
    flush_active_batch(&state, &mut active_batch).await;

    let all_logs = sqlx::query("SELECT category, summary, highlight_cells FROM player_logs ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    assert_eq!(all_logs.len(), 3, "外交・滅亡・集約領土の3件が記録されるべき: {:?}", all_logs.len());
    assert_eq!(all_logs[0].get::<String, _>("category"), "diplomacy");
    assert_eq!(all_logs[1].get::<String, _>("category"), "faction");
    assert_eq!(all_logs[2].get::<String, _>("category"), "war");
    let summary: String = all_logs[2].get("summary");
    assert!(summary.contains("滅亡国"), "summary={}", summary);
    let hl: Option<String> = all_logs[2].get("highlight_cells");
    assert!(hl.is_some());
}

#[tokio::test]
async fn batch_paint_aggregates_multiple_core_attacks_into_single_notification_with_all_cells() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    for x in [11usize, 12usize, 50usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_b', 'h', 100, 1, ?), (2, 'def_b', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 3, 3, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_b".to_string(), tx_def);

    let mut active_batch: Option<ActivePaintBatch> = None;
    for (x, y) in [(11u16, 10u16), (12u16, 10u16)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(20, log));
        }
    }

    assert!(rx_def.try_recv().is_err(), "バッチ確定前は中核侵攻通知が即時発火しないべきです");
    flush_active_batch(&state, &mut active_batch).await;

    let frame = rx_def.try_recv().expect("バッチフラッシュ時に集約された core_attacked が届くべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "core_attacked");
    assert_eq!(ev["cells"], serde_json::json!([[11, 10], [12, 10]]));
    assert!(rx_def.try_recv().is_err(), "2件目以降の重複イベントは送られないべきです");

    let (notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].title, "侵略された！");
    assert_eq!(notifs[0].message, "「進撃国」に領土を 2 マス奪われました！");
    assert_eq!(notifs[0].highlight_cells, Some(vec![[11, 10], [12, 10]]));
}

#[tokio::test]
async fn batch_paint_aggregates_normal_and_core_captures_into_single_notification() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    // (11,10): 通常領土、(12,10): 中核マス、(50,10): 滅亡回避用の残存中核
    let idx_norm = board.idx(11, 10);
    board.cells[idx_norm].faction_id = 2;
    board.cells[idx_norm].color_id = 10;
    board.cells[idx_norm].layers = 1;
    board.cells[idx_norm].set_core(false);
    board.mark_chunk_dirty(11, 10);

    for x in [12usize, 50usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_mix', 'h', 100, 1, ?), (2, 'def_mix', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 3, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_mix".to_string(), tx_def);

    let mut active_batch: Option<ActivePaintBatch> = None;
    for (x, y) in [(11u16, 10u16), (12u16, 10u16)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(30, log));
        }
    }

    // ハイライト上限で座標が省略されても合計件数は維持する。
    active_batch.as_mut().unwrap().captured_enemy_cells.get_mut(&2).unwrap().truncate(1);
    flush_active_batch(&state, &mut active_batch).await;

    let frame = rx_def.try_recv().expect("通常＋中核の混在奪取でも侵略通知が届くべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "core_attacked");
    assert_eq!(ev["captured_count"], 2);
    assert_eq!(ev["cells"], serde_json::json!([[11, 10]]));
    assert!(rx_def.try_recv().is_err());

    let (notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].title, "侵略された！");
    assert_eq!(notifs[0].message, "「進撃国」に領土を 2 マス奪われました！");
    assert_eq!(notifs[0].highlight_cells, Some(vec![[11, 10]]));
}

#[tokio::test]
async fn batch_paint_suppresses_core_attacked_when_defender_becomes_extinct() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    for x in [11usize, 12usize] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(x, 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att_ext', 'h', 100, 1, ?), (2, 'def_ext', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '滅亡国', 10, 2, 100, 2, 2, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_def, mut rx_def) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_def_ext".to_string(), tx_def);

    let mut active_batch: Option<ActivePaintBatch> = None;
    for (x, y) in [(11u16, 10u16), (12u16, 10u16)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(21, log));
        }
    }

    flush_active_batch(&state, &mut active_batch).await;
    assert!(
        rx_def.try_recv().is_err(),
        "バッチ中に相手が滅亡した場合は core_attacked を送らないべきです"
    );
    let (notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(notifs.len(), 1);
    assert_eq!(notifs[0].title, "自勢力滅亡");
}

#[tokio::test]
async fn flush_active_batch_discards_stale_map_generation_batch() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);

    let state = AppState::new(test_config(), pool, board, params.clone(), 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'gen_u', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '世代国', 5, 1, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let (reply, deferred) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let mut active_batch = Some(ActivePaintBatch::from_first(1, deferred.unwrap()));

    // マップ再生成後に古い世代のバッチをフラッシュしても DB へ記録されないこと
    state.regenerate_map(params).await.unwrap();
    flush_active_batch(&state, &mut active_batch).await;
    assert!(active_batch.is_none());

    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'territory'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 0, "マップ再生成後の古いバッチログは破棄されるべきです");
}

#[tokio::test]
async fn ws_batch_paint_log_formats_multi_layer_reinforce_counts() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    for (x, y) in [(10usize, 10usize), (11usize, 10usize)] {
        let idx = board.idx(x, y);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(x == 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'layer_painter', 'h', 50, 1, ?), (2, 'layer_painter2', 'h', 50, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, core_count, territory_count, ever_had_territory, created_at) VALUES (1, 1, '重ね塗り国', 5, 1, 1, 2, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 0, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 自勢力2マスを合計5回重ね塗りするバッチ
    let mut reinforce_batch: Option<ActivePaintBatch> = None;
    for (x, y) in [(10u16, 10u16), (11, 10), (10, 10), (11, 10), (10, 10)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = reinforce_batch.as_mut() {
            b.push(log);
        } else {
            reinforce_batch = Some(ActivePaintBatch::from_first(100, log));
        }
    }
    flush_active_batch(&state, &mut reinforce_batch).await;

    // 2. 空き地2マス (12,10), (13,10) を各3層まで塗るバッチ（占領2回 + 重ね塗り4回 = 合計6回）
    let mut mixed_batch: Option<ActivePaintBatch> = None;
    for (x, y) in [(12u16, 10u16), (13, 10), (12, 10), (13, 10), (12, 10), (13, 10)] {
        let (reply, deferred) = process_cell_action_batch_inner(
            &state,
            "127.0.0.1",
            2,
            ClientActionMsg {
                x,
                y,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = mixed_batch.as_mut() {
            b.push(log);
        } else {
            mixed_batch = Some(ActivePaintBatch::from_first(101, log));
        }
    }
    flush_active_batch(&state, &mut mixed_batch).await;

    let summary_1: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 AND category = 'territory'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let summary_2: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 2 AND category = 'territory'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(
        summary_1.contains("2マス重ね塗り 計5回") && !summary_1.contains("複数選択で"),
        "summary_1={}",
        summary_1
    );
    assert!(
        summary_2.contains("2マス塗り")
            && !summary_2.contains("複数選択で")
            && summary_2.contains("重ね塗り4回"),
        "summary_2={}",
        summary_2
    );
}

#[test]
fn active_paint_batch_caps_flush_deadline_at_max_age_despite_slow_drip_pushes() {
    use crate::board::ActionKind;
    use crate::ws::batch_log::{
        ActivePaintBatch, DeferredTerritoryLog, BATCH_FLUSH_MAX_AGE,
    };
    let make_log = |x: u16| DeferredTerritoryLog {
        actor_faction_id: Some(1),
        batch_id: 1,
        segment_id: String::new(),
        season_id: 1,
        map_generation: 0,
        user_id: 1,
        username: "u1".into(),
        faction_id: 1,
        faction_name: "F1".into(),
        x,
        y: 10,
        kind: ActionKind::CaptureEnemyNormal,
        cost: 1,
        target_faction_id: 2,
        target_faction_name: Some("F2".into()),
        defender_extinct: false,
        defender_recipients: Vec::new(),
        single_summary: "敵領土を奪った".into(),
        pending_key: None,
    };

    let mut batch = ActivePaintBatch::from_first(1, make_log(1));
    // started_at を 19 秒前、last_updated_at を今にして 14 秒おきの低速送信を模擬
    let past = tokio::time::Instant::now() - std::time::Duration::from_secs(19);
    batch.started_at = past;
    batch.push(make_log(2));
    assert!(
        batch.flush_deadline() <= past + BATCH_FLUSH_MAX_AGE,
        "push により last_updated_at が更新されても started_at + MAX_AGE を超えて延長されてはいけません"
    );
    assert!(!batch.is_max_age_reached());

    batch.started_at = tokio::time::Instant::now() - BATCH_FLUSH_MAX_AGE;
    assert!(
        batch.is_max_age_reached(),
        "最大経過時間到達時は即フラッシュ対象と判定されるべきです"
    );
}

#[tokio::test]
async fn batch_paint_invasion_notification_uses_commit_time_recipients() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_a = board.idx(10, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 5;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);

    let idx_d1 = board.idx(11, 10);
    board.cells[idx_d1].faction_id = 2;
    board.cells[idx_d1].color_id = 10;
    board.cells[idx_d1].layers = 1;

    let idx_d_core = board.idx(12, 10);
    board.cells[idx_d_core].faction_id = 2;
    board.cells[idx_d_core].color_id = 10;
    board.cells[idx_d_core].layers = 1;
    board.cells[idx_d_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def_orig', 'h', 50, 2, ?), (3, 'def_late', 'h', 50, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx_orig, mut rx_orig) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_orig".to_string(), tx_orig);
    let (tx_late, mut rx_late) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(3, "tok_late".to_string(), tx_late);

    let (reply, deferred) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let mut active_batch = Some(ActivePaintBatch::from_first(40, deferred.unwrap()));

    // バッチ確定後・flush 前に所属が入れ替わる（uid=2 が脱退し uid=3 が新規加入）
    sqlx::query("DELETE FROM faction_members WHERE faction_id = 2 AND user_id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (2, 3, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    flush_active_batch(&state, &mut active_batch).await;

    // 確定時点の所属メンバー uid=2 に届き、後から加入した uid=3 には届かないこと
    assert!(
        rx_orig.try_recv().is_ok(),
        "確定時点の防衛メンバーへ侵略通知が届くべきです"
    );
    assert!(
        rx_late.try_recv().is_err(),
        "確定後に加入したメンバーへ侵略通知が届いてはいけません"
    );
    let (notifs_orig, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    let (notifs_late, _) = crate::db::list_user_notifications(&state.pool, 1, 3, 10)
        .await
        .unwrap();
    assert_eq!(notifs_orig.len(), 1);
    assert!(notifs_late.is_empty());
}

#[tokio::test]
async fn batch_paint_persists_pre_aggregation_logs_and_recovers_without_duplicates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_core = board.idx(10, 10);
    board.cells[idx_core].faction_id = 1;
    board.cells[idx_core].color_id = 5;
    board.cells[idx_core].layers = 1;
    board.cells[idx_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'batch_u', 'h', 50, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 100, 1, 1, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 別タブ・別集約区間が同じ batch_id=1 を使っていてもサーバー発行の固有 segment_id で分離されることを検証する
    let seg_tab1 = crate::ws::batch_log::next_batch_segment_id();
    let seg_tab2 = crate::ws::batch_log::next_batch_segment_id();
    assert_ne!(seg_tab1, seg_tab2);

    let mut active_batch_tab1: Option<ActivePaintBatch> = None;
    let mut disc1: Option<super::super::action::BatchEncirclementDiscountState> = None;
    for x in [11u16, 12u16] {
        let (reply, deferred) = super::super::action::process_cell_action_batch_with_segment(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            1,
            Some(seg_tab1.clone()),
            &mut disc1,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.expect("遅延ログが返るべきです");
        assert!(log.pending_key.is_some(), "盤面更新と同時に集約前レコードが永続化されるべきです");
        assert_eq!(log.segment_id, seg_tab1);
        if let Some(b) = active_batch_tab1.as_mut() {
            b.push(log);
        } else {
            active_batch_tab1 = Some(ActivePaintBatch::from_first(1, log));
        }
    }

    let mut active_batch_tab2: Option<ActivePaintBatch> = None;
    let mut disc2: Option<super::super::action::BatchEncirclementDiscountState> = None;
    for x in [13u16, 14u16] {
        let (reply, deferred) = super::super::action::process_cell_action_batch_with_segment(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            1,
            Some(seg_tab2.clone()),
            &mut disc2,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.expect("遅延ログが返るべきです");
        assert!(log.pending_key.is_some());
        assert_eq!(log.segment_id, seg_tab2);
        if let Some(b) = active_batch_tab2.as_mut() {
            b.push(log);
        } else {
            active_batch_tab2 = Some(ActivePaintBatch::from_first(1, log));
        }
    }

    // まだ player_logs には公開されていない
    let before_logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE user_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(before_logs, 0);

    // 1) 再起動リカバリで別タブの2区間が混ざらず、それぞれ独立した集約ログ（計2件）として公開される
    let recovered = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered, 2);

    let summaries: Vec<String> = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE user_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        summaries,
        vec![
            "2マス塗り (-2 AP)".to_string(),
            "2マス塗り (-2 AP)".to_string(),
        ]
    );

    // 2) リカバリ再実行や旧メモリバッチの再試行でも重複公開されない
    let recovered_again = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered_again, 0);
    flush_active_batch(&state, &mut active_batch_tab1).await;
    flush_active_batch(&state, &mut active_batch_tab2).await;

    let after_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE user_id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(after_count, 2, "再起動や再試行後も重複して公開されてはいけません");
}

#[tokio::test]
async fn batch_paint_aggregates_invasion_cells_and_counts_per_commit_time_recipient() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_a = board.idx(10, 10);
    board.cells[idx_a].faction_id = 1;
    board.cells[idx_a].color_id = 5;
    board.cells[idx_a].layers = 1;
    board.cells[idx_a].set_core(true);

    for x in [11usize, 12, 13] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
    }
    let idx_d_core = board.idx(14, 10);
    board.cells[idx_d_core].faction_id = 2;
    board.cells[idx_d_core].color_id = 10;
    board.cells[idx_d_core].layers = 1;
    board.cells[idx_d_core].set_core(true);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def_u2', 'h', 50, 2, ?), (3, 'def_u3', 'h', 50, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 100, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 100, 4, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok_u2".to_string(), tx2);
    let (tx3, mut rx3) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(3, "tok_u3".to_string(), tx3);

    // 1マス目 (11,10) 確定時は uid=2 のみ所属
    let (r1, d1) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    let mut active_batch = Some(ActivePaintBatch::from_first(50, d1.unwrap()));

    // バッチ途中で所属が入れ替わる（uid=2 脱退、uid=3 加入）
    sqlx::query("DELETE FROM faction_members WHERE faction_id = 2 AND user_id = 2")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (2, 3, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 2マス目 (12,10) 確定時は uid=3 のみ所属
    let (r2, d2) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(r2[1], STATUS_OK);
    active_batch.as_mut().unwrap().push(d2.unwrap());

    flush_active_batch(&state, &mut active_batch).await;

    // uid=2 は (11,10) の1マスのみ、uid=3 は (12,10) の1マスのみを受信すること
    let f2 = rx2.try_recv().expect("uid=2 へ侵略通知が届くべきです");
    let ev2: serde_json::Value = serde_json::from_slice(&f2[1..]).unwrap();
    assert_eq!(ev2["captured_count"], 1);
    assert_eq!(ev2["cells"], serde_json::json!([[11, 10]]));
    assert!(rx2.try_recv().is_err());

    let f3 = rx3.try_recv().expect("uid=3 へ侵略通知が届くべきです");
    let ev3: serde_json::Value = serde_json::from_slice(&f3[1..]).unwrap();
    assert_eq!(ev3["captured_count"], 1);
    assert_eq!(ev3["cells"], serde_json::json!([[12, 10]]));
    assert!(rx3.try_recv().is_err());

    let (n2, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    let (n3, _) = crate::db::list_user_notifications(&state.pool, 1, 3, 10)
        .await
        .unwrap();
    assert_eq!(n2.len(), 1);
    assert_eq!(n2[0].highlight_cells, Some(vec![[11, 10]]));
    assert_eq!(n3.len(), 1);
    assert_eq!(n3[0].highlight_cells, Some(vec![[12, 10]]));

    // 続けて3マス目 (13,10) を別バッチでフラッシュしても勢力ペア (2, 1) のクールダウンで抑止されること
    let (r3, d3) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 13,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        None,
    )
    .await;
    assert_eq!(r3[1], STATUS_OK);
    let mut batch2 = Some(ActivePaintBatch::from_first(51, d3.unwrap()));
    flush_active_batch(&state, &mut batch2).await;
    assert!(
        rx3.try_recv().is_err(),
        "勢力ペアのクールダウン期間中は後続バッチの侵略通知が抑止されるべきです"
    );
}

#[tokio::test]
async fn flush_active_batch_does_not_deadlock_when_season_writer_waits_during_notification_persist() {
    use crate::board::ActionKind;
    use crate::ws::batch_log::{flush_active_batch, ActivePaintBatch, DeferredTerritoryLog};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = std::sync::Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
         VALUES (1, 'att', 'h', 100, 1, ?), (2, 'def', 'h', 100, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, 1, '攻撃国', 1, 1, ?), (2, 1, '防衛国', 2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 単一接続のインメモリプール接続を一時専有し、flush_active_batch が lifecycle 読み取りロック取得直後に待機する状態を作る
    let held_conn = state.pool.acquire().await.unwrap();
    let mut active_batch = Some(ActivePaintBatch::from_first(
        1,
        DeferredTerritoryLog {
            actor_faction_id: Some(1),
            batch_id: 1,
            segment_id: "test".into(),
            defender_recipients: vec![2],
            pending_key: None,
            season_id: 1,
            map_generation: 0,
            user_id: 1,
            username: "att".into(),
            faction_id: 1,
            faction_name: "攻撃国".into(),
            x: 11,
            y: 10,
            kind: ActionKind::CaptureEnemyNormal,
            cost: 1,
            target_faction_id: 2,
            target_faction_name: Some("防衛国".into()),
            defender_extinct: false,
            single_summary: "敵領土を奪った".into(),
        },
    ));

    let st_flush = std::sync::Arc::clone(&state);
    let flush_task = tokio::spawn(async move {
        flush_active_batch(&st_flush, &mut active_batch).await;
    });

    // flush_active_batch が season_lifecycle_lock.read() を取得するまで待機する
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while state.season_lifecycle_lock.try_write().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("flush_active_batch が読み取りロックを取得するはずです");

    // 読み取りロック保持中に書き込み待ち（マップ再生成・シーズン切替相当）を割り込ませる
    let st_writer = std::sync::Arc::clone(&state);
    let writer_task = tokio::spawn(async move {
        let _w = st_writer.season_lifecycle_lock.write().await;
    });
    // 書き込み待ちがキューに入り、新規 read() がブロックされる状態になるまで待つ
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while state.season_lifecycle_lock.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("書き込み待ちがキューに入るはずです");

    // DB 接続を解放すると、二重読み取りロックがないためデッドロックせず両方完了する
    drop(held_conn);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        flush_task.await.unwrap();
        writer_task.await.unwrap();
    })
    .await
    .expect("書き込み待ちと侵略通知保存が重なってもデッドロックせず完了すべきです");

    let notif_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 2 AND title = '侵略された！'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(notif_count, 1, "防衛側への侵略通知が永続化されているべきです");
}

#[tokio::test]
async fn startup_recovery_restores_defender_notifications_atomically_without_duplicates() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    // 防衛勢力2の通常領土 (11,10),(12,10) と滅亡回避用の中核 (50,10)
    for (x, is_core) in [(11usize, false), (12, false), (50, true)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
        board.mark_chunk_dirty(x, 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 20, 1, ?), (2, 'def', 'h', 20, 2, ?), (3, 'outsider', 'h', 20, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 3, 1, 1, ?), (3, 1, '第三国', 8, 3, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?), (3, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let (fa, fb) = crate::db::war_pair(1, 2);
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) 敵領2マス奪取後に集約前停止（flush_active_batch 未実行）
    let mut active_batch: Option<ActivePaintBatch> = None;
    let mut batch_discount = None;
    let seg = "seg_recover_invasion".to_string();
    for x in [11u16, 12u16] {
        let (reply, deferred) = crate::ws::action::process_cell_action_batch_with_segment(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 5,
                confirm_war: None,
                expected_faction_id: None,
                condition: None,
            },
            false,
            77,
            Some(seg.clone()),
            &mut batch_discount,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
        let log = deferred.unwrap();
        if let Some(b) = active_batch.as_mut() {
            b.push(log);
        } else {
            active_batch = Some(ActivePaintBatch::from_first(77, log));
        }
    }

    // 同一シーズンの再起動復旧を実行
    let recovered = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered, 1);

    // 復旧を繰り返し、さらに旧メモリの flush_active_batch を再試行しても重複しない
    let recovered_again = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered_again, 0);
    flush_active_batch(&state, &mut active_batch).await;

    let log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND user_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(log_count, 1, "行動ログは1件のみであるべきです");

    let (def_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(def_notifs.len(), 1, "防衛側対象者の通知履歴は1件のみであるべきです");
    assert_eq!(def_notifs[0].title, "侵略された！");
    assert_eq!(def_notifs[0].message, "「進撃国」に領土を 2 マス奪われました！");
    assert_eq!(def_notifs[0].highlight_cells, Some(vec![[11, 10], [12, 10]]));

    let (outsider_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 3, 10)
        .await
        .unwrap();
    assert!(outsider_notifs.is_empty(), "対象外のユーザーには通知が届いてはなりません");
}

#[tokio::test]
async fn flush_active_batch_commits_log_and_notifications_in_same_tx() {
    check_batch_history(false).await;
}

#[tokio::test]
async fn failed_batch_recovers_online_without_publishing_active_segment_or_repeating_alert() {
    check_batch_history(true).await;
}

async fn check_batch_history(fail_flush: bool) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    for (x, is_core) in [(11usize, false), (50, true)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
        board.mark_chunk_dirty(x, 10);
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 20, 1, ?), (2, 'def', 'h', 20, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let (fa, fb) = crate::db::war_pair(1, 2);
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut batch_discount = None;
    let (reply, deferred) = crate::ws::action::process_cell_action_batch_with_segment(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: None,
            condition: None,
        },
        false,
        88,
        Some("seg_atomic_flush".to_string()),
        &mut batch_discount,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let mut log = deferred.unwrap();
    let (sender, mut alerts) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "retry_test".into(), sender);
    let slots = state.batch_log_retry_slots.available_permits();
    let mut active_batch = Some(ActivePaintBatch::from_first(88, log.clone()));
    if fail_flush {
        log.segment_id = "still_active".into();
        let mut tx = state.pool.begin().await.unwrap();
        log.pending_key = Some(crate::ws::batch_log::persist_pending_batch_log_in_tx(&mut tx, &log)
            .await.unwrap());
        tx.commit().await.unwrap();
        sqlx::query("CREATE TRIGGER fail_batch BEFORE INSERT ON user_notifications
                     BEGIN SELECT RAISE(ABORT, 'offline'); END")
            .execute(&state.pool).await.unwrap();
    }
    flush_active_batch(&state, &mut active_batch).await;
    assert!(alerts.try_recv().is_ok());
    if fail_flush {
        assert_eq!(state.batch_log_retry_slots.available_permits(), slots - 1);
        let count = || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM player_logs WHERE user_id = 1");
        assert_eq!(count().fetch_one(&state.pool).await.unwrap(), 0);
        sqlx::query("DROP TRIGGER fail_batch").execute(&state.pool).await.unwrap();
        let _finished = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            state.batch_log_retry_slots.acquire_many(slots as u32),
        ).await.unwrap().unwrap();
        assert_eq!(count().fetch_one(&state.pool).await.unwrap(), 1);
        assert_eq!(crate::db::list_user_notifications(&state.pool, 1, 2, 10)
            .await.unwrap().0.len(), 1);
        assert!(alerts.try_recv().is_err());
        // 未終了区間が残っていることを確認し、起動復旧の検証対象から外す。
        assert_eq!(sqlx::query("DELETE FROM game_settings WHERE key = ?")
            .bind(log.pending_key.unwrap()).execute(&state.pool).await.unwrap().rows_affected(), 1);
    }

    // ログ確定直後に停止して起動復旧が走っても、履歴・ログとも各1件のまま重複しない
    let recovered = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered, 0);

    let log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND user_id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(log_count, 1);
    let (def_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(def_notifs.len(), 1);
    assert_eq!(def_notifs[0].highlight_cells, Some(vec![[11, 10]]));
}

#[tokio::test]
async fn flush_active_batch_holds_lifecycle_guard_through_live_alert_enqueue_preventing_new_generation_tagging() {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::Duration;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_base = board.idx(10, 10);
    board.cells[idx_base].faction_id = 1;
    board.cells[idx_base].color_id = 5;
    board.cells[idx_base].layers = 1;
    board.cells[idx_base].set_core(true);
    board.mark_chunk_dirty(10, 10);

    for (x, is_core) in [(11usize, false), (50, true)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
        board.mark_chunk_dirty(x, 10);
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.init_vapid_keys().await.unwrap();
    let mut push_rx = state.take_push_receiver().expect("push_rx exists");

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 20, 1, ?), (2, 'def', 'h', 20, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let (fa, fb) = crate::db::war_pair(1, 2);
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)",
    )
    .bind(fa)
    .bind(fb)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut batch_discount = None;
    let (reply, deferred) = crate::ws::action::process_cell_action_batch_with_segment(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: None,
            condition: None,
        },
        false,
        89,
        Some("seg_gen_guard".to_string()),
        &mut batch_discount,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let old_gen = state.map_generation.load(Ordering::Acquire);

    // 単一接続プールを一時専有し、flush_active_batch が lifecycle 読み取りロック取得直後に DB 待ちになる状態を作る
    let held_conn = state.pool.acquire().await.unwrap();
    let st_flush = Arc::clone(&state);
    let mut active_batch = Some(ActivePaintBatch::from_first(89, deferred.unwrap()));
    let flush_task = tokio::spawn(async move {
        flush_active_batch(&st_flush, &mut active_batch).await;
    });

    tokio::time::timeout(Duration::from_secs(2), async {
        while state.season_lifecycle_lock.try_write().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("flush_active_batch が lifecycle 読み取りロックを取得するはずです");

    // DB 確定と通知投入の合間にマップ再生成・シーズン切替が割り込もうとする
    let st_regen = Arc::clone(&state);
    let regen_task = tokio::spawn(async move {
        let _w = st_regen.season_lifecycle_lock.write().await;
        st_regen.map_generation.fetch_add(1, Ordering::AcqRel);
        st_regen.season_id.fetch_add(1, Ordering::AcqRel);
    });
    tokio::task::yield_now().await;

    // プール接続を解放して flush_active_batch の DB 確定と WS/Push 投入を進める
    drop(held_conn);
    flush_task.await.unwrap();
    regen_task.await.unwrap();

    // 投入された Push ジョブは旧世代名義で記録されており、新世代へ切り替わった現在世代とは不一致になる
    let job = push_rx
        .try_recv()
        .expect("Push キューにジョブが投入されているはずです");
    assert_eq!(
        job.generation.expected, old_gen,
        "旧盤面の侵略通知が新世代名義で投入されてはいけません"
    );
    assert_eq!(
        job.generation.current.load(Ordering::Acquire),
        old_gen + 1
    );
}

#[tokio::test]
async fn flush_active_batch_keeps_db_history_and_live_alert_consistent_when_b_overtakes_during_a_db_retry() {
    use std::sync::Arc;
    use std::time::Duration;

    let tmp_path = std::env::temp_dir().join(format!(
        "seiryokuzu_batch_notify_consistency_{}_{}.sqlite",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let init_pool = crate::db::init_db(&tmp_path).await.unwrap();
    init_pool.close().await;
    let url = format!("sqlite://{}?mode=rwc", tmp_path.to_string_lossy().replace('\\', "/"));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(
            url.parse::<sqlx::sqlite::SqliteConnectOptions>()
                .unwrap()
                .busy_timeout(Duration::from_millis(15)),
        )
        .await
        .unwrap();

    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    for (x, fid, is_core) in [(10usize, 1u16, true), (11, 2, false), (12, 2, false), (13, 2, false), (50, 2, true)] {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = fid;
        board.cells[idx].color_id = if fid == 1 { 5 } else { 10 };
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(is_core);
        board.mark_chunk_dirty(x, 10);
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def1', 'h', 20, 2, ?), (3, 'def2', 'h', 20, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '進撃国', 5, 1, 1, 1, 1, 1, ?), (2, 1, '防衛国', 10, 2, 1, 4, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (2, 2, ?), (2, 3, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 防衛側ユーザー 2 と 3 に WS 受信チャネルを登録
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(16);
    let (tx3, mut rx3) = tokio::sync::mpsc::channel(16);
    state.register_ws_user_sender(2, "tok2".to_string(), tx2);
    state.register_ws_user_sender(3, "tok3".to_string(), tx3);

    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    // 処理A: 宛先 [2], 座標 (11,10), 1マス
    let mut batch_a = Some(ActivePaintBatch::from_first(
        90,
        DeferredTerritoryLog {
            actor_faction_id: Some(1),
            batch_id: 90,
            segment_id: "seg_a".to_string(),
            season_id: 1,
            map_generation: map_gen,
            user_id: 1,
            username: "att".to_string(),
            faction_id: 1,
            faction_name: "進撃国".to_string(),
            x: 11,
            y: 10,
            kind: crate::board::ActionKind::CaptureEnemyNormal,
            cost: 1,
            target_faction_id: 2,
            target_faction_name: Some("防衛国".to_string()),
            defender_extinct: false,
            defender_recipients: vec![2],
            single_summary: "test".to_string(),
            pending_key: None,
        },
    ));
    // 処理B: 宛先 [2, 3], 座標 (12,10), (13,10), 2マス
    let mut batch_b = Some(ActivePaintBatch::from_first(
        91,
        DeferredTerritoryLog {
            actor_faction_id: Some(1),
            batch_id: 91,
            segment_id: "seg_b".to_string(),
            season_id: 1,
            map_generation: map_gen,
            user_id: 1,
            username: "att".to_string(),
            faction_id: 1,
            faction_name: "進撃国".to_string(),
            x: 12,
            y: 10,
            kind: crate::board::ActionKind::CaptureEnemyNormal,
            cost: 1,
            target_faction_id: 2,
            target_faction_name: Some("防衛国".to_string()),
            defender_extinct: false,
            defender_recipients: vec![2, 3],
            single_summary: "test".to_string(),
            pending_key: None,
        },
    ));
    batch_b.as_mut().unwrap().push(DeferredTerritoryLog {
        actor_faction_id: Some(1),
        batch_id: 91,
        segment_id: "seg_b".to_string(),
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        username: "att".to_string(),
        faction_id: 1,
        faction_name: "進撃国".to_string(),
        x: 13,
        y: 10,
        kind: crate::board::ActionKind::CaptureEnemyNormal,
        cost: 1,
        target_faction_id: 2,
        target_faction_name: Some("防衛国".to_string()),
        defender_extinct: false,
        defender_recipients: vec![2, 3],
        single_summary: "test".to_string(),
        pending_key: None,
    });

    // 書き込みロックを専有し、処理Aの1回目 DB 保存を SQLITE_BUSY で再試行待機へ入らせる
    let blocker_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
    let st_a = Arc::clone(&state);
    let task_a = tokio::spawn(async move {
        flush_active_batch(&st_a, &mut batch_a).await;
    });

    // 処理Aが予約を取得して SQLITE_BUSY 待機に入るまで待つ
    tokio::time::timeout(Duration::from_secs(2), async {
        while !state.core_attack_alert_cooldown.contains_key(&(2, 1)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("処理Aが予約を取得するはずです");
    tokio::time::sleep(Duration::from_millis(40)).await;

    // ブロッカーを解放し、処理Aの再試行スリープ中に処理Bを先着完了させる
    blocker_tx.rollback().await.unwrap();
    flush_active_batch(&state, &mut batch_b).await;

    // 処理Aの完了を待つ
    task_a.await.unwrap();

    // DB 履歴は処理Aの内容（宛先 [2] のみ、座標 [[11,10]]、1マス）
    let (u2_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 2, 10)
        .await
        .unwrap();
    let (u3_notifs, _) = crate::db::list_user_notifications(&state.pool, 1, 3, 10)
        .await
        .unwrap();
    assert_eq!(u2_notifs.len(), 1);
    assert_eq!(u2_notifs[0].highlight_cells, Some(vec![[11, 10]]));
    assert_eq!(u2_notifs[0].message, "「進撃国」に領土を奪われました！");
    assert!(u3_notifs.is_empty(), "処理Bの宛先3へ履歴が混入してはいけません");

    // ライブ WS 通知も処理Aの内容と完全一致（ユーザー2のみ、[[11,10]]、1マス）
    let mut u2_events = Vec::new();
    while let Ok(bytes) = rx2.try_recv() {
        if bytes.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let v: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            if v["type"] == "core_attacked" {
                u2_events.push(v);
            }
        }
    }
    let mut u3_events = Vec::new();
    while let Ok(bytes) = rx3.try_recv() {
        if bytes.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let v: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            if v["type"] == "core_attacked" {
                u3_events.push(v);
            }
        }
    }
    assert_eq!(u2_events.len(), 1);
    assert_eq!(u2_events[0]["cells"], serde_json::json!([[11, 10]]));
    assert_eq!(u2_events[0]["captured_count"], serde_json::json!(1));
    assert!(u3_events.is_empty(), "処理Bがライブ通知枠を奪ってはいけません");

    state.pool.close().await;
    let _ = std::fs::remove_file(&tmp_path);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_path.to_string_lossy()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_path.to_string_lossy()));
}

#[tokio::test]
async fn recover_pending_batch_logs_reconstructs_30s_windows_with_per_segment_recipients_and_no_duplicates() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def_stay', 'h', 20, 2, ?), (3, 'def_left', 'h', 20, 0, ?), (4, 'def_join', 'h', 20, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let base_nanos: u64 = 1_700_000_000_000_000_000;
    let sec: u64 = 1_000_000_000;
    let make_log = |batch_id: u32, seg: &str, x: u16, recipients: Vec<i64>| DeferredTerritoryLog {
        actor_faction_id: Some(1),
        batch_id,
        segment_id: seg.to_string(),
        season_id: 1,
        map_generation: 0,
        user_id: 1,
        username: "att".to_string(),
        faction_id: 1,
        faction_name: "進撃国".to_string(),
        x,
        y: 10,
        kind: crate::board::ActionKind::CaptureEnemyNormal,
        cost: 1,
        target_faction_id: 2,
        target_faction_name: Some("防衛国".to_string()),
        defender_extinct: false,
        defender_recipients: recipients,
        single_summary: "test".to_string(),
        pending_key: None,
    };

    // 区間1 (t=0s): 宛先 [2, 3], (11, 10) -> 通知対象
    // 区間2 (t=10s, 30秒枠内): 宛先 [2, 3], (12, 10) -> 30秒枠内のため抑止
    // 区間3 (t=35s, 30秒枠外, 3が離脱し4が加入): 宛先 [2, 4], (13, 10) -> 通知対象（各区間の確定宛先）
    let entries = [
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos, 1u64),
            make_log(1, "seg_1", 11, vec![2, 3]),
        ),
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos + 10 * sec, 2u64),
            make_log(2, "seg_2", 12, vec![2, 3]),
        ),
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos + 35 * sec, 3u64),
            make_log(3, "seg_3", 13, vec![2, 4]),
        ),
    ];
    for (key, log) in &entries {
        let json = serde_json::to_string(log).unwrap();
        sqlx::query("INSERT INTO game_settings (key, value, updated_at) VALUES (?, ?, ?)")
            .bind(key)
            .bind(json)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }

    let recovered = crate::ws::recover_pending_batch_logs_on_startup(&pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered, 3);

    // ユーザー2（残留）: 区間1と区間3の2件を受信（枠内の区間2は抑止）
    let (u2_notifs, _) = crate::db::list_user_notifications(&pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(u2_notifs.len(), 2);
    let u2_cells: Vec<Option<Vec<[u16; 2]>>> =
        u2_notifs.iter().map(|n| n.highlight_cells.clone()).collect();
    assert!(u2_cells.contains(&Some(vec![[11, 10]])));
    assert!(u2_cells.contains(&Some(vec![[13, 10]])));
    assert!(!u2_cells.contains(&Some(vec![[12, 10]])));

    // ユーザー3（途中離脱）: 区間1の1件のみ
    let (u3_notifs, _) = crate::db::list_user_notifications(&pool, 1, 3, 10)
        .await
        .unwrap();
    assert_eq!(u3_notifs.len(), 1);
    assert_eq!(u3_notifs[0].highlight_cells, Some(vec![[11, 10]]));

    // ユーザー4（途中加入）: 区間3の1件のみ
    let (u4_notifs, _) = crate::db::list_user_notifications(&pool, 1, 4, 10)
        .await
        .unwrap();
    assert_eq!(u4_notifs.len(), 1);
    assert_eq!(u4_notifs[0].highlight_cells, Some(vec![[13, 10]]));

    // 再復旧を実行しても重複しない
    let recovered_again = crate::ws::recover_pending_batch_logs_on_startup(&pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered_again, 0);
    let (u2_after, _) = crate::db::list_user_notifications(&pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(u2_after.len(), 2);
}

#[tokio::test]
async fn recover_pending_batch_logs_orders_by_segment_end_time_when_start_and_end_invert() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?), (2, 'def', 'h', 20, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    let base_nanos: u64 = 1_700_000_000_000_000_000;
    let sec: u64 = 1_000_000_000;
    let make_log = |batch_id: u32, seg: &str, x: u16| DeferredTerritoryLog {
        actor_faction_id: Some(1),
        batch_id,
        segment_id: seg.to_string(),
        season_id: 1,
        map_generation: 0,
        user_id: 1,
        username: "att".to_string(),
        faction_id: 1,
        faction_name: "進撃国".to_string(),
        x,
        y: 10,
        kind: crate::board::ActionKind::CaptureEnemyNormal,
        cost: 1,
        target_faction_id: 2,
        target_faction_name: Some("防衛国".to_string()),
        defender_extinct: false,
        defender_recipients: vec![2],
        single_summary: "test".to_string(),
        pending_key: None,
    };

    // 区間A: 開始 t=0s, 終了 t=40s
    // 区間B: 開始 t=5s, 終了 t=10s (開始はAより後だが終了はAより先)
    let entries = [
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos, 1u64),
            make_log(1, "seg_a", 11),
        ),
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos + 5 * sec, 2u64),
            make_log(2, "seg_b", 21),
        ),
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos + 10 * sec, 3u64),
            make_log(2, "seg_b", 22),
        ),
        (
            format!("pending_batch_log:{:020}_{:016x}", base_nanos + 40 * sec, 4u64),
            make_log(1, "seg_a", 12),
        ),
    ];
    for (key, log) in &entries {
        let json = serde_json::to_string(log).unwrap();
        sqlx::query("INSERT INTO game_settings (key, value, updated_at) VALUES (?, ?, ?)")
            .bind(key)
            .bind(json)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }

    let recovered = crate::ws::recover_pending_batch_logs_on_startup(&pool, 1)
        .await
        .unwrap();
    assert_eq!(recovered, 2);

    // 終了時刻順なら B(10s) -> A(40s) で 30 秒差があるため両方通知される
    let (notifs, _) = crate::db::list_user_notifications(&pool, 1, 2, 10)
        .await
        .unwrap();
    assert_eq!(notifs.len(), 2);

    // 再復旧しても重複しない
    assert_eq!(
        crate::ws::recover_pending_batch_logs_on_startup(&pool, 1)
            .await
            .unwrap(),
        0
    );
}

use super::super::{action::*, batch_log::*, connection::*};
use super::e2e::TestWsClient;
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::{begin_immediate, init_memory_db};
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, OP_CLIENT_BATCH_ACTION, OP_CLIENT_BATCH_END, STATUS_ERROR, STATUS_OK};
use crate::season::SeasonPhase;
use crate::state::AppState;
use axum::body::Bytes;
use chrono::Utc;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn joint_discount_without_deadlines_matches_map_cell_and_charged_ap() {
    use axum::extract::{ConnectInfo, Query, State};
    let pool = init_memory_db().await.unwrap();
    let mut board = Board::from_terrain(100, 100, &[1; 10000]);
    let target = board.idx(12, 10);
    for (i, owner) in [(1010, 1), (4040, 2), (1014, 3)] {
        board.cells[i].faction_id = owner;
        board.cells[i].layers = 1;
        board.cells[i].color_id = owner as u8;
        board.cells[i].set_core(true);
    }
    for i in [911, 912, 913, 1011, 1013, 1111, 1112, 1113] {
        let owner = if i % 100 == 13 { 3 } else { 1 };
        board.cells[i].faction_id = owner;
        board.cells[i].layers = 1;
        board.cells[i].color_id = owner as u8;
    }
    board.cells[target].faction_id = 2;
    board.cells[target].color_id = 2;
    board.cells[target].layers = 10;
    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    let params = MapGenParams::default_with_seed(1);
    let mut tx = begin_immediate(&pool).await.unwrap();
    crate::db::persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(1,'joint','h',7,1,?)")
        .bind(&now).execute(&mut *tx).await.unwrap();
    for (id, size) in [(1, 6), (2, 2), (3, 4)] {
        sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,ever_had_territory,created_at)
                     VALUES(?1,1,?2,?1,?1,?3,1,1,?4)")
            .bind(id).bind(format!("F{id}")).bind(size).bind(&now).execute(&mut *tx).await.unwrap();
    }
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,1,3,?)")
        .bind(&now).execute(&mut *tx).await.unwrap();
    crate::db::wars::declare_at_tick(&mut tx, 1, 2, 3, &now, 1).await.unwrap();
    tx.commit().await.unwrap();
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().encirclement_capture_ticks = 0;
    state.game_rules.write().supply_cut_abandon_ticks = 0;
    state.cost_config.write().encirclement_attack_discount_pct = 30;
    let ip = "127.0.0.1:4242".parse().unwrap();
    let map = crate::api::get_board_encirclement(ConnectInfo(ip), State(state.clone()), Default::default()).await;
    let cell = crate::api::get_board_cell(ConnectInfo(ip), State(state.clone()), Default::default(),
        Query(crate::api::BoardCellQuery { x: 12, y: 10 })).await;
    let decode = |response: axum::response::Response| async move {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    };
    assert_eq!(decode(map).await["active_cells"], serde_json::json!([[target, 2]]));
    let detail = decode(cell).await;
    assert_eq!(detail["encirclement"]["is_encircled"], true, "{detail}");
    assert_eq!(detail["encirclement"]["ticks"], 0);
    assert_eq!(detail["encirclement"]["required_ticks"], 0);
    let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, ClientActionMsg {
        x: 12, y: 10, mode: ActionMode::Paint, color_id: 1, confirm_war: None, expected_faction_id: None, condition: None,
    }).await;
    assert_eq!(reply[1], STATUS_OK);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap(), 0);
}

#[tokio::test]
async fn paint_action_applies_realtime_encirclement_attack_discount() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1の中核 (10, 10) と、勢力2の孤立占領地 (12, 10) を8近傍完全包囲する勢力1マス群
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 5;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let x = (12isize + dx) as usize;
            let y = (10isize + dy) as usize;
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 5;
            board.cells[idx].layers = 1;
        }
    }
    // 勢力2の包囲された10層占領地（通常奪取コスト 10 AP、-45% で 6 AP）
    let encircled_idx = board.idx(12, 10);
    board.cells[encircled_idx].faction_id = 2;
    board.cells[encircled_idx].color_id = 10;
    board.cells[encircled_idx].layers = 10;

    // 勢力2の本拠中核 (40, 40) と、その隣の非包囲10層占領地 (12, 15) + 隣接する勢力1マス (11, 15)
    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 10;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let open_adj_idx = board.idx(11, 15);
    board.cells[open_adj_idx].faction_id = 1;
    board.cells[open_adj_idx].color_id = 5;
    board.cells[open_adj_idx].layers = 1;

    let open_enemy_idx = board.idx(12, 15);
    board.cells[open_enemy_idx].faction_id = 2;
    board.cells[open_enemy_idx].color_id = 10;
    board.cells[open_enemy_idx].layers = 10;

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    state.game_rules.write().encirclement_capture_ticks = 5;
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    // 初期 AP = 7（通常コスト 10 AP 未満だが、包囲ボーナス -45% の 6 AP なら足りる）
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 7, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 10, 1, 1, ?), (2, 1, '防御国', 10, 2, 1, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let (fa, fb) = crate::db::war_pair(1, 2);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1. 非包囲の敵10層占領地は通常 10 AP 必要なため AP 7 では不足エラー
    let open_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 15,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(open_reply[1], STATUS_ERROR);

    // 2. 包囲直後（0 Tick 経過）は段階割引 0% のため AP 7 では不足エラー
    let enc_zero_reply = process_cell_action_for_user(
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
    )
    .await;
    assert_eq!(enc_zero_reply[1], STATUS_ERROR);

    // 3. 4 Tick 経過（5 Tick 陥落設定の最大段階）後は -45% = 6 AP となり、AP 7 で奪取成功し残 AP 1 になる
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 10);
        b.cell_encirclement.insert(
            idx,
            crate::board::CellEncirclement {
                owner_faction_id: 2,
                ticks: 4,
            },
        );
    }
    let enc_reply = process_cell_action_for_user(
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
    )
    .await;
    assert_eq!(enc_reply[1], STATUS_OK);
    let rem_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap, 1);
}

async fn batch_discount_fixture() -> Arc<AppState> {
    let pool = init_memory_db().await.unwrap();
    batch_discount_fixture_with_pool(pool).await
}

async fn batch_discount_fixture_with_pool(pool: sqlx::SqlitePool) -> Arc<AppState> {
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力1の中核 (5,5)
    let f1_core = board.idx(5, 5);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    // 勢力2の本拠中核 (45,45)（滅亡防止）
    let f2_core = board.idx(45, 45);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    // クラスタA: y=10, x=10..20 (10マス, 各1層) を勢力1で8近傍完全包囲
    for y in 9..=11usize {
        for x in 9..=20usize {
            let idx = board.idx(x, y);
            if y == 10 && (10..20).contains(&x) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
                if x == 9 && y == 9 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }

    // クラスタB: y=15, x=10..20 (10マス, 各2層) を勢力1で8近傍完全包囲
    for y in 14..=16usize {
        for x in 9..=20usize {
            let idx = board.idx(x, y);
            if y == 15 && (10..20).contains(&x) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 2;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
                if x == 9 && y == 14 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.core_distance_rate = 0.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    // 包囲陥落は無効でも包囲攻撃ボーナスは独立して機能する
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 100, 53, 1, 1, ?), (2, 1, 'F2', 2, 2, 100, 21, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att1', 'h', 7, 1, ?), (3, 'att2', 'h', 14, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?), (1, 3, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    state
}

#[tokio::test]
async fn discount_preview_large_front_cost_and_scans() {
    use crate::ws::action::PREVIEW_SCANS;

    // 50万マス中、100×100 の敵領を完全包囲。攻撃地点の斜め隣に自国中核を置く。
    for (layers, threshold, expected_scans) in [(1, 1, 0), (2, 1, 1), (1, 0, 1)] {
        let state = batch_discount_fixture().await;
        let mut board = Board::from_terrain(1000, 500, &vec![1; 500_000]);
        for y in 9..=110 {
            for x in 9..=110 {
                let idx = board.idx(x, y);
                let enemy = (10..110).contains(&x) && (10..110).contains(&y);
                let cell = &mut board.cells[idx];
                cell.faction_id = if enemy { 2 } else { 1 };
                cell.color_id = cell.faction_id as u8;
                cell.layers = if (x, y) == (10, 10) { layers } else { 1 };
                cell.set_core((x, y) == (9, 9));
            }
        }
        let home = board.idx(200, 200);
        board.cells[home].faction_id = 2;
        board.cells[home].layers = 1;
        board.cells[home].set_core(true);
        *state.board.write() = Board::from_cells(1000, 500, board.cells);
        {
            let mut cfg = state.cost_config.write();
            cfg.core_distance_rate = 1.0;
            cfg.core_distance_threshold = threshold;
        }
        let msg = ClientActionMsg {
            x: 10, y: 10, mode: ActionMode::Paint, color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        };
        let (reply, scans) = PREVIEW_SCANS.scope(std::cell::Cell::new((0, 0)), async {
            let reply = crate::ws::process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
            (reply, PREVIEW_SCANS.with(std::cell::Cell::get))
        }).await;
        assert_eq!(reply[1], STATUS_OK);
        let cost = u16::from_le_bytes([reply[8], reply[9]]);
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        eprintln!("layers={layers} threshold={threshold} scans={scans:?} cost={cost} ap={ap}");
        // 基本1AP、2層の2AP、距離加算込み2APのいずれも割引解決後は1AP。
        assert_eq!((scans, cost, ap), ((expected_scans, 0), 1, 6));
    }
}

#[tokio::test]
async fn discount_preview_one_ap_rechecks_after_lock_wait() {
    let state = batch_discount_fixture().await;
    let msg = ClientActionMsg {
        x: 10, y: 10, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: None, condition: None,
    };
    let lock = state.action_mutex.lock().await;
    let permits = state.encirclement_diag_sem.available_permits();
    let attack = PREVIEW_SCANS.scope(std::cell::Cell::new((0, 0)), async {
        let reply = process_cell_action_for_user(&state, "127.0.0.1", 1, msg).await;
        assert_eq!(reply[1], STATUS_OK);
        assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), 3);
        assert_eq!(PREVIEW_SCANS.with(std::cell::Cell::get), (0, 1));
    });
    let edit = async {
        // 先読みの枠が返った後、正式評価前に4APへ変更。30%割引後の3APを徴収する。
        assert_eq!(state.encirclement_diag_sem.available_permits(), permits - 1);
        let _all = state.encirclement_diag_sem.acquire_many(permits as u32).await.unwrap();
        state.cost_config.write().enemy_normal_multiplier = 4.0;
        drop(lock);
    };
    tokio::join!(biased; attack, edit);
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(ap, 4);
}

#[tokio::test]
async fn discount_preview_one_ap_batch_keeps_fraction() {
    let state = batch_discount_fixture().await;
    let msg = ClientActionMsg {
        x: 10, y: 10, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: None, condition: None,
    };
    let mut batch = None;
    PREVIEW_SCANS.scope(std::cell::Cell::new((0, 0)), async {
        let (reply, _) = process_cell_action_batch_with_discount(
            &state, "127.0.0.1", 1, msg, false, 1, &mut batch, None,
        ).await;
        assert_eq!(reply[1], STATUS_OK);
        assert_eq!(PREVIEW_SCANS.with(std::cell::Cell::get), (1, 0));
    }).await;
    assert_eq!(batch.unwrap().net_cost_x100_sum, 70);
}

#[tokio::test]
async fn discount_preview_survives_simple_reinforce() {
    use crate::ws::action::{PREVIEW_GATE, PREVIEW_SCANS};
    let state = batch_discount_fixture().await;
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let msg = ClientActionMsg { x: 10, y: 15, mode: ActionMode::Paint, color_id: 1,
        confirm_war: None, expected_faction_id: None, condition: None };
    let attack = PREVIEW_GATE.scope(gate.clone(), PREVIEW_SCANS.scope(std::cell::Cell::new((0, 0)), async {
        let mut batch = None;
        let (reply,_) = process_cell_action_batch_with_discount(
            &state,"127.0.0.1",1,msg,false,1,&mut batch,None).await;
        assert_eq!(reply[1],STATUS_OK);
        assert_eq!(u16::from_le_bytes([reply[8],reply[9]]),1);
        assert_eq!(PREVIEW_SCANS.with(std::cell::Cell::get), (1, 0));
    }));
    let reinforce = async {
        gate.wait().await;
        let reply = crate::ws::process_cell_action_for_user(
            &state,"127.0.0.2",3,ClientActionMsg{x:5,y:5,..msg}).await;
        assert_eq!(reply[1],STATUS_OK);
        gate.wait().await;
    };
    tokio::join!(attack,reinforce);
}

#[tokio::test]
async fn discount_preview_is_rechecked_after_enemy_border_changes() {
    for changed in [false, true] {
        let state = batch_discount_fixture().await;
        let lock = state.action_mutex.lock().await;
        let permits = state.encirclement_diag_sem.available_permits();
        let mut batch = None;
        let attack = process_cell_action_batch_with_discount(
            &state, "127.0.0.1", 1,
            ClientActionMsg { x: 10, y: 15, mode: ActionMode::Paint, color_id: 1, confirm_war: None, expected_faction_id: None, condition: None },
            false, 1, &mut batch, None,
        );
        let edit = async {
            // 先読みの枠が返却されるまで操作ロックを保持する。
            assert_eq!(state.encirclement_diag_sem.available_permits(), permits - 1);
            let _all = state.encirclement_diag_sem.acquire_many(permits as u32).await.unwrap();
            if changed {
                let mut board = state.board.write();
                let idx = board.idx(11, 14);
                board.cells[idx].faction_id = 0;
                board.cells[idx].layers = 0;
                state.bump_paint_version(1, 1, 0);
            }
            drop(lock);
        };
        let ((reply, _), ()) = tokio::join!(biased; attack, edit);
        assert_eq!(reply[1], STATUS_OK);
        assert_eq!(u16::from_le_bytes([reply[8], reply[9]]), if changed { 2 } else { 1 });
    }
}

#[tokio::test]
async fn discount_preview_is_rechecked_when_port_generation_advances() {
    let state = batch_discount_fixture().await;
    let lock = state.action_mutex.lock().await;
    let permits = state.encirclement_diag_sem.available_permits();
    let mut batch = None;
    let attack = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 15,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        1,
        &mut batch,
        None,
    );
    let edit = async {
        assert_eq!(state.encirclement_diag_sem.available_permits(), permits - 1);
        let _all = state.encirclement_diag_sem.acquire_many(permits as u32).await.unwrap();
        {
            let mut board = state.board.write();
            let idx = board.idx(11, 14);
            board.cells[idx].faction_id = 0;
            board.cells[idx].layers = 0;
            // snapshot_version を進めず発進港世代だけ進めても先読みが無効化され再計算されること
            state.bump_encirclement_port_seas_for_factions(&[2]);
        }
        drop(lock);
    };
    let ((reply, _), ()) = tokio::join!(biased; attack, edit);
    assert_eq!(reply[1], STATUS_OK);
    assert_eq!(
        u16::from_le_bytes([reply[8], reply[9]]),
        2,
        "発進港世代の不一致を検知して再計算され、割引なしの2APになるべきです"
    );
}

#[tokio::test]
async fn parallel_batches_consume_rounding_debt_once() {
    let state = batch_discount_fixture().await;
    let generation = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state.batch_discount_rounding_debt.insert((1, 1, generation, 1), (40, std::time::Instant::now(), 1));
    let attack = |x| {
        let state = state.clone();
        async move {
            let mut batch = None;
            let (reply, _) = process_cell_action_batch_with_discount(
                &state, "127.0.0.1", 1,
                ClientActionMsg { x, y: 15, mode: ActionMode::Paint, color_id: 1, confirm_war: None, expected_faction_id: None, condition: None },
                false, u32::from(x), &mut batch, None,
            ).await;
            assert_eq!(reply[1], STATUS_OK);
            batch.unwrap().carried_debt
        }
    };
    let (left, right) = tokio::join!(attack(10), attack(11));
    assert_eq!(left + right, 40);
    assert!(!state.batch_discount_rounding_debt.contains_key(&(1, 1, generation, 1)));
}

#[tokio::test]
async fn batch_encirclement_attack_discount_applies_to_total_ap_across_cells() {
    let state = batch_discount_fixture().await;
    // バッチ1: 1層×10マス（割引前 10 AP → -30% で合計 7 AP）を初期AP 7 で完走できる
    let mut batch_discount: Option<BatchEncirclementDiscountState> = None;
    let mut spent_sum_a: u32 = 0;
    for x in 10u16..20u16 {
        let (reply, _) = process_cell_action_batch_with_discount(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            101,
            &mut batch_discount,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK, "1層クラスタ ({}, 10) は成功するべきです", x);
        let step_cost = u16::from_le_bytes([reply[8], reply[9]]);
        spent_sum_a += u32::from(step_cost);
    }
    assert_eq!(spent_sum_a, 7);
    let ap_after_a: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_a, 0);

    // バッチ2: 2層×10マス（割引前 20 AP → -30% で合計 14 AP）を初期AP 14 で完走できる（別ユーザーでレート制限を分離）
    batch_discount = None;
    let mut spent_sum_b: u32 = 0;
    for x in 10u16..20u16 {
        let (reply, _) = process_cell_action_batch_with_discount(
            &state,
            "127.0.0.1",
            3,
            ClientActionMsg {
                x,
                y: 15,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            102,
            &mut batch_discount,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK, "2層クラスタ ({}, 15) は成功するべきです", x);
        let step_cost = u16::from_le_bytes([reply[8], reply[9]]);
        spent_sum_b += u32::from(step_cost);
    }
    assert_eq!(spent_sum_b, 14);
    let ap_after_b: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 3")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_b, 0);
}

#[tokio::test]
async fn batch_encirclement_zero_cost_step_succeeds_at_zero_ap_and_expires_after_idle() {
    use super::super::action::{process_cell_action_batch_with_discount, BatchEncirclementDiscountState};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    // 勢力1・勢力2の本拠中核
    let f1_core = board.idx(2, 2);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(27, 27);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    // 勢力2の1層×3マス (10..=12, 10) を勢力1で完全包囲
    for y in 9..=11usize {
        for x in 9..=13usize {
            let idx = board.idx(x, y);
            if y == 10 && (10..=12).contains(&x) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
                if x == 9 && y == 9 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.core_distance_rate = 0.0;
        cc.encirclement_attack_discount_pct = 30;
    }
    state.game_rules.write().encirclement_capture_ticks = 0;

    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 100, 13, 1, 1, ?), (2, 1, 'F2', 2, 2, 100, 4, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 初期 AP 1: 1マス目で AP 1→0、2マス目は累積差分 0 AP で残 AP 0 のまま成功する
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att1', 'h', 1, 1, ?)",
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
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut batch_discount: Option<BatchEncirclementDiscountState> = None;

    // 送信時に無料と見積もった2マス目が補強され、端数精算後も有料になる。
    let free = crate::protocol::ClientBatchActionMsg::decode(&[
        crate::protocol::OP_CLIENT_BATCH_ACTION, 11, 0, 10, 0, 0, 1, 0,
        201, 0, 0, 0, 1, 0, 0, 0, 0, 0,
    ]).unwrap();
    // 1マス目: 1 AP 消費し残 AP 0 になる
    let (r1, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: Some(crate::protocol::PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: Some(1),
                ..Default::default()
            }),
        },
        false,
        201,
        &mut batch_discount,
        None,
    )
    .await;
    assert_eq!(r1[1], STATUS_OK);
    assert_eq!(u16::from_le_bytes([r1[8], r1[9]]), 1);

    let idx = state.board.read().idx(11, 10);
    state.board.write().cells[idx].layers = 3;
    sqlx::query("UPDATE users SET ap = 5 WHERE id = 1").execute(&state.pool).await.unwrap();
    let (rejected, log) = process_cell_action_batch_with_discount(
        &state, "127.0.0.1", 1, free.action, false, 201, &mut batch_discount, None,
    ).await;
    assert_eq!(rejected[1], STATUS_ERROR);
    assert!(String::from_utf8_lossy(&rejected).contains("再見積もり"));
    assert!(log.is_none());
    assert_eq!(state.board.read().cells[idx].faction_id, 2);
    assert_eq!(state.board.read().cells[idx].layers, 3);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool).await.unwrap(), 5);
    sqlx::query("UPDATE users SET ap = 0 WHERE id = 1").execute(&state.pool).await.unwrap();
    state.board.write().cells[idx].layers = 1;

    // 2マス目: 保有 AP 0 の状態でも累積差分 0 AP のため早期リターンされず成功する
    let (r2, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: Some(crate::protocol::PaintCondition {
                expected_owner: None,
                disable_alliance_support: false,
                max_cost_ap: Some(0),
                ..Default::default()
            }),
        },
        false,
        201,
        &mut batch_discount,
        None,
    )
    .await;
    assert_eq!(r2[1], STATUS_OK, "残AP 0 でも累積差分 0 AP ステップは成功するべきです");
    assert_eq!(u16::from_le_bytes([r2[8], r2[9]]), 0);

    // 無操作タイムアウト超過後は同じ batch_id でも累積が失効し、残 AP 0 では早期拒否される
    if let Some(st) = batch_discount.as_mut() {
        st.last_updated_at = tokio::time::Instant::now()
            - (BATCH_FLUSH_IDLE_TIMEOUT + Duration::from_secs(1));
    }
    let (r3, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        201,
        &mut batch_discount,
        None,
    )
    .await;
    assert_eq!(r3[1], STATUS_ERROR, "無操作タイムアウト後の 0 AP 実行は拒否されるべきです");
}

#[tokio::test]
async fn ws_batch_end_resets_encirclement_discount_accumulation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut board = Board::from_terrain(sz, sz, &vec![1u8; sz * sz]);

    let f1_core = board.idx(2, 2);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(27, 27);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 2;
    board.cells[f2_core].set_core(true);

    for y in 9..=11usize {
        for x in 9..=12usize {
            let idx = board.idx(x, y);
            if y == 10 && (10..=11).contains(&x) {
                board.cells[idx].faction_id = 2;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 2;
            } else {
                board.cells[idx].faction_id = 1;
                board.cells[idx].layers = 1;
                board.cells[idx].color_id = 1;
                if x == 9 && y == 9 {
                    board.cells[idx].set_core(true);
                }
            }
        }
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.core_distance_rate = 0.0;
        cc.encirclement_attack_discount_pct = 30;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 1, 1, 100, 11, 1, 1, ?), (2, 1, 'F2', 2, 2, 100, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'ws_enc_u', 'h', 5, 1, ?)",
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
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let token = "ws-enc-reset-tok";
    let expires = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?))")
        .bind(crate::auth::hash_session_token(token))
        .bind(&now)
        .bind(&expires)
        .execute(&state.pool)
        .await
        .unwrap();

    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let mut client =
        TestWsClient::connect(addr, Some(&format!("seiryokuzu_session={token}"))).await;

    // バッチ1: 1マス目 (10,10) を実行（1 AP 消費）して OP_CLIENT_BATCH_END で終了
    let bid1 = 77u32.to_le_bytes();
    let mut act1 = Vec::with_capacity(12);
    act1.push(OP_CLIENT_BATCH_ACTION);
    act1.extend_from_slice(&10u16.to_le_bytes());
    act1.extend_from_slice(&10u16.to_le_bytes());
    act1.push(0);
    act1.push(1);
    act1.push(0);
    act1.extend_from_slice(&bid1);
    client.send_binary(&act1).await;

    let res1 = client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            b.first() == Some(&crate::protocol::OP_SERVER_ACTION_RESULT)
        })
        .await;
    assert_eq!(res1[1], STATUS_OK);
    assert_eq!(u16::from_le_bytes([res1[8], res1[9]]), 1);

    let mut end1 = Vec::with_capacity(5);
    end1.push(OP_CLIENT_BATCH_END);
    end1.extend_from_slice(&bid1);
    client.send_binary(&end1).await;

    // 同じ batch_id=77 で再送しても、BatchEnd でリセット済みのため 0 AP にならず 1 AP 消費する
    let mut act2 = Vec::with_capacity(12);
    act2.push(OP_CLIENT_BATCH_ACTION);
    act2.extend_from_slice(&11u16.to_le_bytes());
    act2.extend_from_slice(&10u16.to_le_bytes());
    act2.push(0);
    act2.push(1);
    act2.push(0);
    act2.extend_from_slice(&bid1);
    client.send_binary(&act2).await;

    let res2 = client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            b.first() == Some(&crate::protocol::OP_SERVER_ACTION_RESULT)
        })
        .await;
    assert_eq!(res2[1], STATUS_OK);
    assert_eq!(
        u16::from_le_bytes([res2[8], res2[9]]),
        1,
        "OP_CLIENT_BATCH_END 後は累積割引がリセットされ 1 AP 消費になるべきです"
    );

    server_handle.abort();
}

#[tokio::test]
async fn defender_pays_full_cost_except_for_encirclement() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1（防衛側）の中核 (10, 10)
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 5;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    // 勢力2の孤立占領地 (12, 10) を勢力1が包囲
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let idx = board.idx((12isize + dx) as usize, (10isize + dy) as usize);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 5;
            board.cells[idx].layers = 1;
            if dx == -1 && dy == -1 {
                board.cells[idx].set_core(true);
            }
        }
    }
    let encircled_idx = board.idx(12, 10);
    board.cells[encircled_idx].faction_id = 2;
    board.cells[encircled_idx].color_id = 10;
    board.cells[encircled_idx].layers = 10;

    // 非包囲の10層占領地
    let open_adj = board.idx(11, 15);
    board.cells[open_adj].faction_id = 1;
    board.cells[open_adj].color_id = 5;
    board.cells[open_adj].layers = 1;
    board.cells[open_adj].set_core(true);
    let open_enemy = board.idx(12, 15);
    board.cells[open_enemy].faction_id = 2;
    board.cells[open_enemy].color_id = 10;
    board.cells[open_enemy].layers = 10;

    // 5層の中核と予備中核
    let core_adj = board.idx(11, 18);
    board.cells[core_adj].faction_id = 1;
    board.cells[core_adj].color_id = 5;
    board.cells[core_adj].layers = 1;
    board.cells[core_adj].set_core(true);
    let enemy_core = board.idx(12, 18);
    board.cells[enemy_core].faction_id = 2;
    board.cells[enemy_core].color_id = 10;
    board.cells[enemy_core].layers = 5;
    board.cells[enemy_core].set_core(true);

    let f2_reserve_core = board.idx(40, 40);
    board.cells[f2_reserve_core].faction_id = 2;
    board.cells[f2_reserve_core].color_id = 10;
    board.cells[f2_reserve_core].layers = 1;
    board.cells[f2_reserve_core].set_core(true);

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    state.game_rules.write().encirclement_capture_ticks = 5;
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    // 包囲6 AP + 通常10 AP + 中核8 AP
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'def', 'h', 24, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (2, 'att', 'h', 50, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'Def', 5, 1, ?), (2, 1, 'Att', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    // 勢力2が侵略側（attacker_faction_id = 2）、勢力1が防衛側
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 包囲のみ -45%
    {
        let mut b = state.board.write();
        let idx = b.idx(12, 10);
        b.cell_encirclement.insert(
            idx,
            crate::board::CellEncirclement {
                owner_faction_id: 2,
                ticks: 4,
            },
        );
    }
    let res1 = process_cell_action(
        &state,
        "127.0.0.1",
        Some(1),
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 0, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res1[1], STATUS_OK);
    assert_eq!(u16::from_le_bytes([res1[8], res1[9]]), 6);

    // 非包囲の通常マス
    let res2 = process_cell_action(
        &state,
        "127.0.0.1",
        Some(1),
        ClientActionMsg {
            x: 12,
            y: 15,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 0, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res2[1], STATUS_OK);
    assert_eq!(u16::from_le_bytes([res2[8], res2[9]]), 10);

    // 敵中核マス
    let res3 = process_cell_action(
        &state,
        "127.0.0.1",
        Some(1),
        ClientActionMsg {
            x: 12,
            y: 18,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 0, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(res3[1], STATUS_OK);
    assert_eq!(u16::from_le_bytes([res3[8], res3[9]]), 8);
}

#[tokio::test]
async fn batch_defender_pays_full_cost_for_unencircled_cells() {
    use super::super::action::{process_cell_action_batch_with_discount, BatchEncirclementDiscountState};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1（防衛側）の中核 (10, 10)
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 5;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    // 勢力2（侵略側）の1層通常マスを10マス横並び (11..=20, 10) + 予備中核 (40, 40)
    for x in 11..=20 {
        let idx = board.idx(x, 10);
        board.cells[idx].faction_id = 2;
        board.cells[idx].color_id = 10;
        board.cells[idx].layers = 1;
    }
    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 10;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    // 非包囲の10マスで10 AP
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'def', 'h', 10, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'Def', 5, 1, ?), (2, 1, 'Att', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let mut batch_discount: Option<BatchEncirclementDiscountState> = None;
    let mut total_spent: u32 = 0;
    for x in 11u16..=20 {
        let (reply, _) = process_cell_action_batch_with_discount(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                confirm_war: None,
                color_id: 0, expected_faction_id: None, condition: None,
            },
            false,
            100,
            &mut batch_discount,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK, "x={x} が失敗しました");
        total_spent += u32::from(u16::from_le_bytes([reply[8], reply[9]]));
    }
    assert_eq!(total_spent, 10);
}

#[tokio::test]
async fn single_cell_capture_of_encircled_cell_invalidates_encirclement_cache() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);

    // 勢力1の隣接領土・中核と、勢力2の中核＋包囲中非中核セルを配置
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(20, 20);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let target_idx = board.idx(11, 10);
    board.cells[target_idx].faction_id = 2;
    board.cells[target_idx].layers = 1;
    board.cell_encirclement.insert(
        target_idx,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'Att', 5, 1, ?), (2, 1, 'Def', 10, 2, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 包囲キャッシュを事前に格納する
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let epoch_before = state
        .read_encirclement_cache(1, map_gen, std::time::Duration::from_secs(60))
        .unwrap_err();
    assert!(state.store_encirclement_cache_if_fresh(
        1,
        map_gen,
        epoch_before,
        Bytes::from_static(b"{\"cells\":[[331,2,3]]}"),
    ));
    assert!(state
        .read_encirclement_cache(1, map_gen, std::time::Duration::from_secs(60))
        .is_ok());

    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 0, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    assert!(!state.board.read().cell_encirclement.contains_key(&target_idx));
    assert!(
        state
            .read_encirclement_cache(1, map_gen, std::time::Duration::from_secs(60))
            .is_err(),
        "包囲中セルの単セル奪取後は encirclement_cache が即時無効化されるべきです"
    );
}

#[tokio::test]
async fn batch_discount_last_updated_at_refreshes_on_non_discounted_step() {
    let pool = init_memory_db().await.unwrap();
    let size = 50usize;
    let terrain = vec![1u8; size * size];
    let mut board = Board::from_terrain(size, size, &terrain);
    let idx = board.idx(10, 10);
    board.cells[idx].faction_id = 1;
    board.cells[idx].set_core(true);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'p1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let past = tokio::time::Instant::now() - std::time::Duration::from_secs(10);
    let mut active_discount = Some(BatchEncirclementDiscountState {
        batch_id: 77,
        season_id: 1,
        map_generation: state.map_generation.load(std::sync::atomic::Ordering::Acquire),
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 3,
        raw_cost_sum: 2,
        net_cost_x100_sum: 140,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 2,
        started_at: past,
        last_updated_at: past,
        step_count: 1,
    });

    let mut ended = active_discount.unwrap();
    ended.discounted_cost_sum = 1;
    let mut expired = ended;
    expired.last_updated_at -= std::time::Duration::from_secs(60);
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &expired);
    assert!(!state.batch_discount_rounding_debt.contains_key(&(1, 1, map_gen, 1)));
    for _ in 0..2 {
        crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &ended);
    }
    assert_eq!(state.batch_discount_rounding_debt.get(&(1, 1, map_gen, 1)).unwrap().0, 80);

    let (reply, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 0, expected_faction_id: None, condition: None,
        },
        false,
        77,
        &mut active_discount,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let updated_at = active_discount
        .as_ref()
        .expect("バッチ割引状態は維持されるべき")
        .last_updated_at;
    assert!(
        updated_at > past,
        "非割引マスの同一バッチ成功時に last_updated_at が更新されるべきです"
    );
}

#[tokio::test]
async fn allied_sea_supply_consistent_across_tick_api_and_manual_attack_and_invalidates() {
    use crate::api::{get_board_cell, BoardCellQuery};
    use axum::body::to_bytes;
    use axum::extract::{ConnectInfo, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use std::collections::{HashMap, HashSet};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let sz = 50usize;
    let mut terrain = vec![1u8; sz * sz];
    // y=2 のみ海(0)
    for x in 0..sz {
        terrain[2 * sz + x] = 0;
    }
    let mut board = Board::from_terrain(sz, sz, &terrain);

    // 勢力1の中核 (10,10) と、勢力2の沿岸橋頭堡 (4,3) を陸側から包囲する勢力1マス群
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 5;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    for y in 3..=4 {
        for x in 3..=5 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 5;
            board.cells[idx].layers = 1;
            if x == 3 && y == 4 {
                board.cells[idx].set_core(true);
            }
        }
    }
    // 勢力2の沿岸10層占領地 (4,3)（通常 10 AP、包囲 -45% なら 6 AP）
    let beach = board.idx(4, 3);
    board.cells[beach].faction_id = 2;
    board.cells[beach].color_id = 10;
    board.cells[beach].layers = 10;
    // 勢力2の本拠中核 (40,40)（海に接していない内陸）
    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 10;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);
    // 対岸 (4,1) に参戦同盟・勢力3の発進港（中核）を配置
    let ally_port = board.idx(4, 1);
    board.cells[ally_port].faction_id = 3;
    board.cells[ally_port].color_id = 15;
    board.cells[ally_port].layers = 1;
    board.cells[ally_port].set_core(true);
    // 包囲経過は最大段階（4/5 Tick）を入れておき、包囲判定のみが割引可否を左右する状態にする
    board.cell_encirclement.insert(
        beach,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 4,
        },
    );

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.game_rules.write().encirclement_capture_ticks = 5;
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    // 勢力1ユーザー（AP 7: 通常10 APでは不足、包囲-45%の6 APなら奪取可能）
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'att', 'h', 7, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 1, 6, 1, 1, ?), (2, 1, 'F2', 10, 2, 1, 2, 1, 1, ?), (3, 1, 'F3', 15, 3, 1, 1, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    // 勢力2と勢力3を同盟に所属させ、war_id=100 で勢力1と共同交戦させる
    sqlx::query("INSERT INTO alliances (id, season_id, name, color_id) VALUES (10, 1, '連合', 10)")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO alliance_members (id, season_id, alliance_id, faction_id) VALUES (20, 1, 10, 2), (21, 1, 10, 3)",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at, war_id) VALUES (1, 1, 2, 1, ?, 100), (1, 1, 3, 1, ?, 100)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO war_members (war_id, fid, name, seat, attacking, joined) VALUES (100, 1, 'F1', NULL, 1, 1), (100, 2, 'F2', 20, 0, 1), (100, 3, 'F3', 21, 0, 1)",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    let ip: SocketAddr = "198.51.100.77:12345".parse().unwrap();
    let fetch_cell_encirclement = |state: Arc<AppState>| async move {
        let resp = get_board_cell(
            ConnectInfo(ip),
            State(state),
            HeaderMap::new(),
            Query(BoardCellQuery { x: 4, y: 3 }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1024 * 64).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        json["encirclement"].clone()
    };

    // 各状態の盤面を複製し、手動攻撃に影響させずに陥落数と対象マスの所有者を調べる。
    let tick_outcome = |state: Arc<AppState>| async move {
        let support = crate::db::support::load(&state.pool, 1, &HashSet::new())
            .await
            .unwrap();
        let wars: HashSet<(u16, u16)> = [
            crate::board::war_pair_u16(1, 2),
            crate::board::war_pair_u16(1, 3),
        ]
        .into_iter()
        .collect();
        let colors: HashMap<u16, u8> = [(1, 5), (2, 10), (3, 15)].into_iter().collect();
        let mut cloned = {
            let b = state.board.read();
            let mut nb = Board::from_cells_and_painters(
                b.width,
                b.height,
                b.cells.clone(),
                b.cell_painters.clone(),
            );
            nb.cell_encirclement = b.cell_encirclement.clone().into();
            nb
        };
        let rep = crate::tick::run_board_tick_with_encirclement_and_support(
            &mut cloned,
            10,
            5,
            50,
            1,
            &wars,
            &colors,
            Some(&support),
        );
        (rep.encircled_captures, cloned.cells[beach].faction_id)
    };

    // --- 状態A: 参戦同盟あり・発進港あり ---
    // 1. マス情報API: 非包囲かつ海上補給あり
    let enc_a = fetch_cell_encirclement(Arc::clone(&state)).await;
    assert_eq!(enc_a["is_encircled"], serde_json::json!(false));
    assert_eq!(enc_a["has_sea_supply"], serde_json::json!(true));
    // 2. 手動攻撃: 包囲割引なし (10 AP) のため AP 7 では不足エラー
    let manual_a = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 4,
            y: 3,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(manual_a[1], STATUS_ERROR);
    assert_eq!(u16::from_le_bytes([manual_a[8], manual_a[9]]), 10);
    assert!(std::str::from_utf8(&manual_a[12..]).unwrap().contains("APが不足"));
    let rem_ap_a: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap_a, 7);
    // 3. Tick判定: 参戦同盟海上補給により包囲陥落しない
    assert_eq!(tick_outcome(Arc::clone(&state)).await, (0, 2));

    // --- 状態B: 参戦同盟の発進港喪失（勢力3の中核喪失 + キャッシュ無効化） ---
    {
        let mut b = state.board.write();
        b.cells[ally_port].faction_id = 0;
        b.cells[ally_port].set_core(false);
    }
    state.bump_encirclement_port_seas_for_factions(&[3]);
    // 1. マス情報API: キャッシュが無効化され包囲中に切り替わる
    let enc_b = fetch_cell_encirclement(Arc::clone(&state)).await;
    assert_eq!(enc_b["is_encircled"], serde_json::json!(true));
    assert_eq!(enc_b["has_sea_supply"], serde_json::json!(false));
    // 2. Tick判定: 同盟関係が続いていても発進港の喪失で陥落する
    assert_eq!(tick_outcome(Arc::clone(&state)).await, (1, 1));
    // 3. 手動攻撃: 包囲割引 (-45% = 6 AP) が適用され、AP 7 で奪取成功し残 AP 1
    let manual_b = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 4,
            y: 3,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(manual_b[1], STATUS_OK);
    let rem_ap_b: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(rem_ap_b, 1);

    // --- 状態C: 発進港を復元した後に同盟離脱 ---
    {
        let mut b = state.board.write();
        b.cells[beach].faction_id = 2;
        b.cells[beach].color_id = 10;
        b.cells[beach].layers = 10;
        b.cells[ally_port].faction_id = 3;
        b.cells[ally_port].color_id = 15;
        b.cells[ally_port].set_core(true);
        b.cell_encirclement.insert(
            beach,
            crate::board::CellEncirclement {
                owner_faction_id: 2,
                ticks: 4,
            },
        );
    }
    state.bump_encirclement_port_seas_for_factions(&[2, 3]);
    sqlx::query("UPDATE users SET ap = 7 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    // まず発進港復元で再び非包囲になることを確認
    let enc_restored = fetch_cell_encirclement(Arc::clone(&state)).await;
    assert_eq!(enc_restored["is_encircled"], serde_json::json!(false));
    // 勢力3が同盟離脱
    sqlx::query("DELETE FROM alliance_members WHERE season_id = 1 AND faction_id = 3")
        .execute(&state.pool)
        .await
        .unwrap();
    // 1. マス情報API: 同盟離脱により包囲中に切り替わる
    let enc_c = fetch_cell_encirclement(Arc::clone(&state)).await;
    assert_eq!(enc_c["is_encircled"], serde_json::json!(true));
    // 2. Tick判定: 包囲陥落する
    assert_eq!(tick_outcome(Arc::clone(&state)).await, (1, 1));
    // 3. 手動攻撃: 包囲割引が効いて奪取成功
    let manual_c = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 4,
            y: 3,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(manual_c[1], STATUS_OK);
}

#[tokio::test]
async fn batch_discount_rounding_debt_does_not_reject_non_encircled_cell_at_exact_ap() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(50, 50, &vec![1u8; 2500]);

    // 勢力1 (10,10) が勢力2 の非包囲1層マス (11,10)（通常コスト 1 AP）に隣接
    let a = board.idx(10, 10);
    board.cells[a].faction_id = 1;
    board.cells[a].color_id = 5;
    board.cells[a].layers = 1;
    board.cells[a].set_core(true);

    let target = board.idx(11, 10);
    board.cells[target].faction_id = 2;
    board.cells[target].color_id = 10;
    board.cells[target].layers = 1;
    // 勢力2 の中核を隣接配置して非包囲状態にする
    let f2_core = board.idx(12, 10);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 10;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cost = state.cost_config.write();
        cost.claim_cost = 1;
        cost.enemy_normal_multiplier = 1.0;
        cost.encirclement_attack_discount_pct = 20;
    }
    {
        let mut rules = state.game_rules.write();
        rules.encirclement_capture_ticks = 0;
    }
    let now = "2026-01-01T00:00:00Z";
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 1, ?), (2, 1, 'F2', 10, 2, 1, ?)",
    )
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 1, 1, ?)",
    )
    .bind(now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, 1, 2, ?)",
    )
    .bind(now)
    .execute(&state.pool)
    .await
    .unwrap();

    // 繰越端数 debt=80（eval.cost=1, max_enc_pct=20% なら preview_step が 2 AP を返す状態）を仕込む
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    state
        .batch_discount_rounding_debt
        .insert((1, 1, map_gen, 1), (80, std::time::Instant::now(), 1));

    let mut active_discount = None;
    let (reply, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            confirm_war: None,
            color_id: 5, expected_faction_id: None, condition: None,
        },
        false,
        99,
        &mut active_discount,
        None,
    )
    .await;
    assert_eq!(
        reply[1], STATUS_OK,
        "非包囲マスの通常コスト 1 AP を保有しているのに繰越端数で誤拒否されてはならない"
    );
}

#[tokio::test]
async fn batch_discount_expiring_during_mutex_wait_settles_once_across_failure_retry_and_other_tab() {
    let state = batch_discount_fixture().await;
    // 1) バッチ1で2マス塗って端数40 (net=140, paid=100) を溜める
    let mut batch: Option<BatchEncirclementDiscountState> = None;
    for x in [10u16, 11u16] {
        let (reply, _) = process_cell_action_batch_with_discount(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            1,
            &mut batch,
            None,
        )
        .await;
        assert_eq!(reply[1], STATUS_OK);
    }
    {
        let st = batch.as_mut().unwrap();
        assert_eq!(st.net_cost_x100_sum, 140);
        assert_eq!(st.discounted_cost_sum, 1);
        // 排他待ち開始直前は期限内、80ms経過でアイドル期限を跨ぐ状態にする
        st.last_updated_at = tokio::time::Instant::now()
            - super::super::batch_log::BATCH_FLUSH_IDLE_TIMEOUT
            + std::time::Duration::from_millis(80);
    }

    // 2) action_mutex を保持したまま120ms待って期限を跨がせ、さらにAP=0で失敗させる
    sqlx::query("UPDATE users SET ap = 0 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let hold_guard = state.action_mutex.lock().await;
    let st_clone = state.clone();
    let fail_task = tokio::spawn(async move {
        let mut b = batch;
        let (reply, _) = process_cell_action_batch_with_discount(
            &st_clone,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 12,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
            false,
            1,
            &mut b,
            None,
        )
        .await;
        (reply, b)
    });
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    drop(hold_guard);
    let (fail_reply, mut batch_after_fail) = fail_task.await.unwrap();
    assert_eq!(fail_reply[1], STATUS_ERROR);
    // 失敗しても旧累積は一度だけ精算され、ローカル状態はクリアされている（二重精算しない）
    assert!(batch_after_fail.is_none());
    let gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let debt_after_fail = state
        .batch_discount_rounding_debt
        .get(&(1, 1, gen, 1))
        .map(|e| e.value().0)
        .unwrap_or(0);
    assert_eq!(debt_after_fail, 40);

    // 3) 別タブからの端数(20)が合流したあとで再試行しても、旧端数40と別タブ端数20が失われず合計60が一度だけ引き継がれる
    state
        .batch_discount_rounding_debt
        .entry((1, 1, gen, 1))
        .and_modify(|e| e.0 += 20)
        .or_insert((20, std::time::Instant::now(), 1));
    sqlx::query("UPDATE users SET ap = 10 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let (retry_reply, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 1,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        1,
        &mut batch_after_fail,
        None,
    )
    .await;
    assert_eq!(retry_reply[1], STATUS_OK);
    let settled = batch_after_fail.unwrap();
    assert_eq!(settled.carried_debt, 60);
    assert_eq!(settled.net_cost_x100_sum, 130); // 60 + 70
    assert_eq!(settled.discounted_cost_sum, 1);
    assert!(!state.batch_discount_rounding_debt.contains_key(&(1, 1, gen, 1)));
}

#[tokio::test]
async fn peek_batch_discount_rounding_debt_with_ttl_ms_returns_debt_and_expiry() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let (d0, ttl0) =
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 1);
    assert_eq!((d0, ttl0), (0, 0));

    state
        .batch_discount_rounding_debt
        .insert((1, 1, map_gen, 1), (25, std::time::Instant::now(), 1));
    let (d1, ttl1) =
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 1);
    assert_eq!(d1, 25);
    assert!(ttl1 > 0 && ttl1 <= 60_000);

    // 異なる勢力IDや期限切れでは (0, 0) を返す
    assert_eq!(
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 2),
        (0, 0)
    );
    state.batch_discount_rounding_debt.insert(
        (1, 1, map_gen, 1),
        (
            25,
            std::time::Instant::now() - std::time::Duration::from_secs(61),
            1,
        ),
    );
    assert_eq!(
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 1),
        (0, 0)
    );
}

#[tokio::test]
async fn record_batch_discount_rounding_debt_notifies_zero_debt_on_batch_end() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);

    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let _conn_id = state.register_ws_user_sender(1, "tok".to_string(), tx);

    let now = tokio::time::Instant::now();
    // 実負担(200) >= 割引後厳密値(140) → 端数繰越 0 で終了したバッチ
    let ended_zero = BatchEncirclementDiscountState {
        batch_id: 10,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 3,
        raw_cost_sum: 2,
        net_cost_x100_sum: 140,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 2,
        started_at: now,
        last_updated_at: now,
        step_count: 1,
    };

    crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &ended_zero);

    let frame = rx
        .try_recv()
        .expect("残高 0 で終わったバッチでも batch_discount_debt_updated が通知されるべき");
    let json_str = std::str::from_utf8(&frame[1..]).unwrap();
    let val: serde_json::Value = serde_json::from_str(json_str).unwrap();
    assert_eq!(val["type"], "batch_discount_debt_updated");
    assert_eq!(val["user_id"], 1);
    assert_eq!(val["faction_id"], 1);
    assert_eq!(val["season_id"], 1);
    assert_eq!(val["map_generation"], map_gen);
    assert_eq!(val["debt_x100"], 0);
    assert_eq!(val["ttl_ms"], 0);
}

#[tokio::test]
async fn finish_client_batch_end_notifies_once_after_early_log_flush_and_ignores_stale_or_duplicate() {
    use crate::ws::connection::{
        finish_client_batch_end, ActiveBatchEndContext, BatchEndOutcome,
    };

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);

    // 既存残高 35（残り有効期限あり）をセット
    state
        .batch_discount_rounding_debt
        .insert((1, 1, map_gen, 2), (35, std::time::Instant::now(), 1));

    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let _conn_id = state.register_ws_user_sender(1, "tok".to_string(), tx);
    let (origin_tx, mut origin_rx) = tokio::sync::mpsc::channel(8);

    // ケース1: 200マスちょうどや時間超過で active_batch (ログ区間) が先に確定して None になった割引なしバッチ
    let mut active_batch = None;
    let mut active_batch_discount = None;
    let mut active_batch_end_ctx = Some(ActiveBatchEndContext {
        batch_id: 42,
        user_id: 1,
        faction_id: 2,
        season_id: 1,
        map_generation: map_gen,
        last_updated_at: tokio::time::Instant::now(),
    });

    // 古い batch_id=41 の終了通知は無視され、active_batch_end_ctx も消費しない
    assert_eq!(
        finish_client_batch_end(
            &state,
            41,
            &mut active_batch,
            &mut active_batch_discount,
            &mut active_batch_end_ctx,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Unmatched
    );
    assert!(origin_rx.try_recv().is_err());
    assert!(rx.try_recv().is_err());
    assert!(active_batch_end_ctx.is_some());

    // 一致する batch_id=42 の終了通知 → 送信元接続へ batch_id=42 付きの確定残高 35 を1回だけ通知する
    assert_eq!(
        finish_client_batch_end(
            &state,
            42,
            &mut active_batch,
            &mut active_batch_discount,
            &mut active_batch_end_ctx,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Handled
    );
    let frame = origin_rx
        .try_recv()
        .expect("ログ先行確定後の割引なしバッチ終了でも送信元へ確定残高が通知されるべき");
    let val: serde_json::Value =
        serde_json::from_str(std::str::from_utf8(&frame[1..]).unwrap()).unwrap();
    assert_eq!(val["type"], "batch_discount_debt_updated");
    assert_eq!(val["batch_id"], 42);
    assert_eq!(val["user_id"], 1);
    assert_eq!(val["faction_id"], 2);
    assert_eq!(val["season_id"], 1);
    assert_eq!(val["map_generation"], map_gen);
    assert_eq!(val["debt_x100"], 35);
    assert!(val["ttl_ms"].as_u64().unwrap() > 0);
    assert!(origin_rx.try_recv().is_err(), "送信元への確定確認は1回だけであるべき");
    assert!(rx.try_recv().is_err(), "割引なしの終了では別タブへ batch_id 付き確認を送らないこと");

    // 重複した batch_id=42 の終了通知は無視され再通知しない
    assert_eq!(
        finish_client_batch_end(
            &state,
            42,
            &mut active_batch,
            &mut active_batch_discount,
            &mut active_batch_end_ctx,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Unmatched
    );
    assert!(origin_rx.try_recv().is_err());

    // ケース2: ログが先に確定(active_batch=None)し、現行の割引(43)がアイドル期限切れの状態
    let old_time = tokio::time::Instant::now() - std::time::Duration::from_secs(20);
    let mut aged_discount = Some(BatchEncirclementDiscountState {
        batch_id: 43,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 2,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 12,
        raw_cost_sum: 2,
        net_cost_x100_sum: 140,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 2,
        started_at: old_time,
        last_updated_at: old_time,
        step_count: 1,
    });
    let mut end_ctx_43 = Some(ActiveBatchEndContext {
        batch_id: 43,
        user_id: 1,
        faction_id: 2,
        season_id: 1,
        map_generation: map_gen,
        last_updated_at: old_time,
    });
    // 不一致の古い終了(41)では現行の期限切れ割引(43)を変更せず通知も 0 回
    assert_eq!(
        finish_client_batch_end(
            &state,
            41,
            &mut active_batch,
            &mut aged_discount,
            &mut end_ctx_43,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Unmatched
    );
    assert!(aged_discount.is_some(), "不一致の終了で現行の割引状態を消費しないこと");
    assert!(end_ctx_43.is_some(), "不一致の終了で現行の終了照合を消費しないこと");
    assert!(origin_rx.try_recv().is_err(), "不一致の終了では送信元通知 0 回であること");
    assert!(rx.try_recv().is_err(), "不一致の終了では全タブ通知 0 回であること");

    // 一致する終了(43)では全タブ同期(batch_id なし)と送信元確認(batch_id=43)をそれぞれ 1 回ずつ送る
    assert_eq!(
        finish_client_batch_end(
            &state,
            43,
            &mut active_batch,
            &mut aged_discount,
            &mut end_ctx_43,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Handled
    );
    assert!(aged_discount.is_none());
    assert!(end_ctx_43.is_none());
    let broadcast_frame = rx.try_recv().expect("全タブ向けの残高同期が1回配信されること");
    let broadcast_val: serde_json::Value =
        serde_json::from_str(std::str::from_utf8(&broadcast_frame[1..]).unwrap()).unwrap();
    assert!(broadcast_val.get("batch_id").is_none(), "全タブ同期には batch_id を付けないこと");
    assert!(rx.try_recv().is_err(), "全タブ同期は 1 回だけであること");

    let confirm_frame = origin_rx.try_recv().expect("送信元へ batch_id=43 付きの確定確認が1回返ること");
    let confirm_val: serde_json::Value =
        serde_json::from_str(std::str::from_utf8(&confirm_frame[1..]).unwrap()).unwrap();
    assert_eq!(confirm_val["batch_id"], 43);
    assert!(
        broadcast_val["debt_version"].as_u64().unwrap_or(0) > 0,
        "全タブ同期にサーバー側 debt_version が付与されること"
    );
    assert_eq!(
        confirm_val["debt_version"], broadcast_val["debt_version"],
        "同一バッチ終了の全タブ同期と送信元ACKが同じスナップショット版を持つこと"
    );
    assert!(origin_rx.try_recv().is_err(), "送信元確認は 1 回だけであること");
}

#[tokio::test]
async fn active_discount_batch_ids_tracks_unfinalized_batches_per_user() {
    let state = batch_discount_fixture().await;
    assert!(state.active_discount_batches_for_user(1).is_empty());

    // 同一ユーザーが2タブ（別 conn_id: 101, 102）で同じ batch_id=1 を実行しても接続単位で区別する
    state.mark_active_discount_batch(1, 101, 1);
    state.mark_active_discount_batch(1, 102, 1);
    state.mark_active_discount_batch(1, 101, 12);
    state.mark_active_discount_batch(2, 201, 1);
    assert_eq!(
        state.active_discount_batches_for_user(1),
        vec![(101, 1), (101, 12), (102, 1)]
    );
    assert_eq!(state.active_discount_batches_for_user(2), vec![(201, 1)]);

    // タブA(conn_id=101)の batch_id=1 だけ終了すると (101, 1) が外れ、タブB(conn_id=102)の (102, 1) は残る
    state.unmark_active_discount_batch(1, 101, 1);
    assert_eq!(
        state.active_discount_batches_for_user(1),
        vec![(101, 12), (102, 1)]
    );
    state.unmark_active_discount_batch(1, 101, 12);
    state.unmark_active_discount_batch(1, 102, 1);
    assert!(state.active_discount_batches_for_user(1).is_empty());
}

#[tokio::test]
async fn origin_ack_checks_session_revocation_expiry_and_reports_overflow() {
    use crate::ws::connection::{
        finish_client_batch_end, should_send_authenticated_origin_ack, ActiveBatchEndContext,
        BatchEndOutcome,
    };

    let state = batch_discount_fixture().await;
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);

    // 1. 送信待ち中のセッション失効・期限切れを送信直前で抑止する
    let revoked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let handle = crate::state::WsSenderHandle {
        conn_id: 1,
        expires_at_unix: 2_000,
        revoked: std::sync::Arc::clone(&revoked),
        revoked_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
        suppress_disconnect_record: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    assert!(should_send_authenticated_origin_ack(Some(&handle), 1_999));
    // 期限切れでは残高付き ACK を配信しない
    assert!(!should_send_authenticated_origin_ack(Some(&handle), 2_000));
    // 失効フラグが立ったら期限内でも配信しない
    revoked.store(true, std::sync::atomic::Ordering::Release);
    assert!(!should_send_authenticated_origin_ack(Some(&handle), 1_500));
    assert!(!should_send_authenticated_origin_ack(None, 1_500));

    // 2. ACK キュー満杯時は AckOverflow を返し再同期回復へつなげられること
    let (full_tx, _full_rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(1);
    full_tx.try_send(axum::body::Bytes::from_static(b"occupied")).unwrap();
    let mut active_batch = None;
    let mut active_discount = None;
    let mut end_ctx = Some(ActiveBatchEndContext {
        batch_id: 77,
        user_id: 1,
        faction_id: 2,
        season_id: 1,
        map_generation: map_gen,
        last_updated_at: tokio::time::Instant::now(),
    });
    assert_eq!(
        finish_client_batch_end(
            &state,
            77,
            &mut active_batch,
            &mut active_discount,
            &mut end_ctx,
            Some(&full_tx),
        )
        .await,
        BatchEndOutcome::AckOverflow
    );

    // 3. ACK 受信側閉鎖時は AckClosed を返すこと
    let (closed_tx, closed_rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(1);
    drop(closed_rx);
    let mut end_ctx2 = Some(ActiveBatchEndContext {
        batch_id: 78,
        user_id: 1,
        faction_id: 2,
        season_id: 1,
        map_generation: map_gen,
        last_updated_at: tokio::time::Instant::now(),
    });
    assert_eq!(
        finish_client_batch_end(
            &state,
            78,
            &mut active_batch,
            &mut active_discount,
            &mut end_ctx2,
            Some(&closed_tx),
        )
        .await,
        BatchEndOutcome::AckClosed
    );
}

#[tokio::test]
async fn idle_flush_expires_end_ctx_after_200_cell_non_discounted_flush_and_ignores_late_batch_end() {
    use crate::ws::connection::{
        finish_client_batch_end, handle_idle_batch_flush, next_batch_flush_deadline,
        ActiveBatchEndContext, BatchEndOutcome,
    };

    let state = batch_discount_fixture().await;
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let (origin_tx, mut origin_rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(8);

    // 割引累積なし・200セル到達で active_batch は即時確定済み(None)・active_batch_discount も None・
    // active_batch_end_ctx だけが残った状態で BatchEnd が未着のケース
    let mut active_batch = None;
    let mut active_batch_discount = None;
    let updated_at = tokio::time::Instant::now();
    let mut active_batch_end_ctx = Some(ActiveBatchEndContext {
        batch_id: 200,
        user_id: 1,
        faction_id: 2,
        season_id: 1,
        map_generation: map_gen,
        last_updated_at: updated_at,
    });
    state.mark_active_discount_batch(1, 301, 200);

    // ログ区間が None でも論理バッチ期限からタイマーが設定されること
    let deadline = next_batch_flush_deadline(
        &active_batch,
        &active_batch_discount,
        &active_batch_end_ctx,
    );
    assert!(deadline.is_some(), "終了照合コンテキストのみ残存時も無操作タイマーが動くこと");
    let deadline = deadline.unwrap();

    // 期限到達前は解放されない
    handle_idle_batch_flush(
        &state,
        updated_at + std::time::Duration::from_secs(10),
        &mut active_batch,
        &mut active_batch_discount,
        &mut active_batch_end_ctx,
    )
    .await;
    assert!(active_batch_end_ctx.is_some());

    // 期限到達後は終了照合コンテキストが解放され、未終了登録も解除できる
    handle_idle_batch_flush(
        &state,
        deadline,
        &mut active_batch,
        &mut active_batch_discount,
        &mut active_batch_end_ctx,
    )
    .await;
    assert!(active_batch_end_ctx.is_none());
    state.unmark_active_discount_batch(1, 301, 200);
    assert!(state.active_discount_batches_for_user(1).is_empty());

    // 遅延して届いた BatchEnd では二重確定・再通知しない
    assert_eq!(
        finish_client_batch_end(
            &state,
            200,
            &mut active_batch,
            &mut active_batch_discount,
            &mut active_batch_end_ctx,
            Some(&origin_tx),
        )
        .await,
        BatchEndOutcome::Unmatched
    );
    assert!(origin_rx.try_recv().is_err());
}

#[tokio::test]
async fn reverse_order_debt_settlement_preserves_newer_ttl_and_same_generation_addition() {
    let state = batch_discount_fixture().await;
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let now = tokio::time::Instant::now();
    let older = now - std::time::Duration::from_secs(40);

    // 1) 別タブの新しいバッチ (now, 端数30) を先に精算する
    let newer_batch = BatchEncirclementDiscountState {
        batch_id: 2,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 130,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: now,
        last_updated_at: now,
        step_count: 1,
    };
    let snap1 = crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &newer_batch)
        .expect("newer settlement should produce snapshot");
    assert_eq!(snap1.0, 30);
    assert!(snap1.1 > 50_000, "新しい端数の有効期限は約60秒あるべき: ttl={}", snap1.1);
    let gen1 = state.batch_discount_rounding_debt.get(&(1, 1, map_gen, 1)).unwrap().value().2;
    assert!(gen1 > 0);

    // 2) 続いて古いバッチ (now - 40s, 端数20) を逆順で精算しても、合計50となり有効期限が縮まないこと
    let older_batch = BatchEncirclementDiscountState {
        batch_id: 1,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 120,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: older,
        last_updated_at: older,
        step_count: 1,
    };
    let snap2 = crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &older_batch)
        .expect("older reverse settlement should produce snapshot");
    assert_eq!(snap2.0, 50);
    assert!(
        snap2.1 > 50_000,
        "逆順精算で新しい端数の有効期限が縮んではならない: ttl={}",
        snap2.1
    );
    assert_eq!(
        state.batch_discount_rounding_debt.get(&(1, 1, map_gen, 1)).unwrap().value().2,
        gen1,
        "同一アクティブ残高への加算は同じ残高世代を維持するべき"
    );
}

#[tokio::test]
async fn commit_after_old_debt_expiry_and_replacement_preserves_new_generation_debt() {
    let dir = std::env::temp_dir().join(format!(
        "seiryokuzu_debt_gen_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("test.db");
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let state = batch_discount_fixture_with_pool(pool).await;
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let now_std = std::time::Instant::now();

    // 1) 旧世代(gen=10)の残高40を登録し、Tab A がこの世代を参照して計算・確定待ちになる状況を再現
    state
        .batch_discount_rounding_debt
        .insert((1, 1, map_gen, 1), (40, now_std, 10));
    let mut batch_a: Option<BatchEncirclementDiscountState> = None;

    // 確定TX開始直前で一時停止させ、旧残高を失効させて別タブの新バッチ(端数30)で新世代へ置換する
    let entered_a = std::sync::Arc::new(tokio::sync::Notify::new());
    let proceed_a = std::sync::Arc::new(tokio::sync::Notify::new());
    let _hook_a = crate::ws::action::paint::install_before_apply_paint_tx_hook(
        &state,
        entered_a.clone(),
        proceed_a.clone(),
    );
    let st_clone = state.clone();
    let task_a = tokio::spawn(async move {
        let mut b = batch_a;
        let (reply, _) = process_cell_action_batch_with_discount(
            &st_clone,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 10,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None,
                expected_faction_id: Some(1),
                condition: None,
            },
            false,
            101,
            &mut b,
            None,
        )
        .await;
        (reply, b)
    });

    // Tab A が action_mutex を取り、割引計算(carried_debt=40, gen=10)を終えて TX 開始直前で待機するまで待つ
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_a.notified())
        .await
        .expect("Tab A が prepare_paint_plan 完了後に一時停止するべき");
    // 旧残高を期限切れにし、別タブが新残高30を登録（新世代へ置換される）
    state.batch_discount_rounding_debt.insert(
        (1, 1, map_gen, 1),
        (
            40,
            std::time::Instant::now() - std::time::Duration::from_secs(61),
            10,
        ),
    );
    let now_tok = tokio::time::Instant::now();
    let tab_b_ended = BatchEncirclementDiscountState {
        batch_id: 202,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 130,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: now_tok,
        last_updated_at: now_tok,
        step_count: 1,
    };
    let new_snap =
        crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &tab_b_ended)
            .unwrap();
    assert_eq!(new_snap.0, 30);
    let new_gen = state.batch_discount_rounding_debt.get(&(1, 1, map_gen, 1)).unwrap().value().2;
    assert_ne!(new_gen, 10);

    // 一時停止解除 → Tab A が確定
    proceed_a.notify_one();
    let (reply_a, b_after_a) = task_a.await.unwrap();
    assert_eq!(reply_a[1], STATUS_OK);
    batch_a = b_after_a;
    assert_eq!(batch_a.unwrap().carried_debt, 40);
    assert_eq!(batch_a.unwrap().carried_debt_generation, 10);

    // 失効・置換後の新世代残高(30)と期限が Tab A の確定で差し引かれていないこと
    let (remaining_debt, remaining_ttl) =
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 1);
    assert_eq!(
        remaining_debt, 30,
        "失効・置換後の新世代残高を旧計算の carried_debt で差し引いてはならない"
    );
    assert!(remaining_ttl > 50_000);

    // 2) 対照ケース: 同一世代(new_gen)へ後着加算(+25 => 合計55)された状態で確定した場合は、
    //    参照した30だけ差し引かれ後着加算25が保持されること
    let entered_c = std::sync::Arc::new(tokio::sync::Notify::new());
    let proceed_c = std::sync::Arc::new(tokio::sync::Notify::new());
    let _hook_c = crate::ws::action::paint::install_before_apply_paint_tx_hook(
        &state,
        entered_c.clone(),
        proceed_c.clone(),
    );
    let st_clone2 = state.clone();
    let task_c = tokio::spawn(async move {
        let mut b: Option<BatchEncirclementDiscountState> = None;
        let (reply, _) = process_cell_action_batch_with_discount(
            &st_clone2,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 11,
                y: 10,
                mode: ActionMode::Paint,
                color_id: 1,
                confirm_war: None,
                expected_faction_id: Some(1),
                condition: None,
            },
            false,
            303,
            &mut b,
            None,
        )
        .await;
        (reply, b)
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_c.notified())
        .await
        .expect("Tab C が prepare_paint_plan 完了後に一時停止するべき");
    let tab_d_ended = BatchEncirclementDiscountState {
        batch_id: 404,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 125,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: tokio::time::Instant::now(),
        last_updated_at: tokio::time::Instant::now(),
        step_count: 1,
    };
    let merged_snap =
        crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &tab_d_ended)
            .unwrap();
    assert_eq!(merged_snap.0, 55);
    assert_eq!(
        state.batch_discount_rounding_debt.get(&(1, 1, map_gen, 1)).unwrap().value().2,
        new_gen
    );

    proceed_c.notify_one();
    let (reply_c, _) = task_c.await.unwrap();
    assert_eq!(reply_c[1], STATUS_OK);
    let (after_same_gen_debt, _) =
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 1);
    assert_eq!(
        after_same_gen_debt, 25,
        "同一世代の後着加算25は保持され、計算に使った30だけ差し引かれるべき"
    );
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn delayed_settlement_of_old_faction_does_not_overwrite_new_faction_debt() {
    let state = batch_discount_fixture().await;
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    let now = tokio::time::Instant::now();

    // 1) 旧勢力A(1)で未精算のバッチ割引状態（端数30）を抱えている
    let old_faction_batch = BatchEncirclementDiscountState {
        batch_id: 10,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 1,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 130,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: now,
        last_updated_at: now,
        step_count: 1,
    };

    // 2) 新勢力B(3)を作成し、ユーザー1を移籍させる（Bも勢力2と交戦状態にし、包囲攻撃可能な隣接地を配置）
    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (3, 1, '移籍先国', 8, 1, 1, 3, 3, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET faction_id = 3, ap = 20 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM faction_members WHERE user_id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (3, 1, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    let (fa, fb) = crate::db::war_pair(3, 2);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    {
        let mut board = state.board.write();
        // クラスタB(y=15, x=10..20)の外周を勢力3単独で包囲して包囲割引対象にする
        for y in 14..=16usize {
            for x in 9..=20usize {
                if y == 15 && (10..20).contains(&x) {
                    continue;
                }
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 3;
                board.cells[idx].color_id = 8;
                board.cells[idx].layers = 1;
                board.cells[idx].set_core(matches!((x, y), (9, 15) | (10, 14) | (10, 16)));
                board.mark_chunk_dirty(x, y);
            }
        }
    }

    // 3) 別タブで新勢力B(3)の端数(40)を確定する
    let new_faction_batch = BatchEncirclementDiscountState {
        batch_id: 20,
        season_id: 1,
        map_generation: map_gen,
        user_id: 1,
        faction_id: 3,
        encirclement_discount_pct: 30,
        encirclement_capture_ticks: 0,
        raw_cost_sum: 2,
        net_cost_x100_sum: 140,
        carried_debt: 0,
        carried_debt_generation: 0,
        discounted_cost_sum: 1,
        started_at: now,
        last_updated_at: now,
        step_count: 1,
    };
    let snap_b = crate::ws::action::paint::record_batch_discount_rounding_debt(&state, &new_faction_batch)
        .expect("new faction settlement should succeed");
    assert_eq!(snap_b.0, 40);
    assert!(snap_b.1 > 50_000);

    // 4) 旧勢力A(1)の無操作期限到達で後から精算される
    let mut active_batch = None;
    let mut active_discount = Some(old_faction_batch);
    let mut active_end_ctx = None;
    crate::ws::connection::handle_idle_batch_flush(
        &state,
        now + crate::ws::batch_log::BATCH_FLUSH_IDLE_TIMEOUT,
        &mut active_batch,
        &mut active_discount,
        &mut active_end_ctx,
    )
    .await;
    assert!(active_discount.is_none());

    // 5) 新勢力B(3)の残高(40)と有効期限が消えず維持されていること
    let (debt_b, ttl_b) =
        crate::ws::peek_batch_discount_rounding_debt_with_ttl_ms(&state, 1, 1, map_gen, 3);
    assert_eq!(debt_b, 40, "旧勢力の遅延精算で新勢力の端数残高が消えてはならない");
    assert!(ttl_b > 50_000, "新勢力の有効期限が維持されるべき: ttl={ttl_b}");

    // 6) 次回の新勢力B(3)での包囲攻撃で端数40が引き継がれ、1マス(140) + 端数(40) = 180 -> 2 AP消費（端数なしなら1 AP）となること
    let mut next_b_batch = None;
    let (reply, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 15,
            mode: ActionMode::Paint,
            color_id: 8,
            confirm_war: None,
            expected_faction_id: Some(3),
            condition: None,
        },
        false,
        21,
        &mut next_b_batch,
        None,
    )
    .await;
    assert_eq!(reply[1], STATUS_OK);
    let next_state = next_b_batch.expect("新勢力Bのバッチ割引状態が記録されるべき");
    assert_eq!(next_state.faction_id, 3);
    assert_eq!(next_state.carried_debt, 40);
    assert_eq!(next_state.net_cost_x100_sum, 180);
    assert_eq!(next_state.discounted_cost_sum, 2);
}

#[tokio::test]
async fn paint_action_without_supply_cut_keeps_memory_and_db_encirclement_in_sync() {
    let pool = init_memory_db().await.unwrap();
    let mut params = MapGenParams::default_with_seed(1);
    params.width = 250;
    params.height = 250;
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);

    // 勢力1の中核 (10, 10)、勢力2の中核 (40, 40)
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].color_id = 5;
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].set_core(true);

    let f2_core = board.idx(40, 40);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].color_id = 10;
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].set_core(true);

    // (12, 10) と (13, 10) を完全に囲む勢力1の包囲環（x=11..=14, y=9..=11）
    for y in 9..=11 {
        for x in 11..=14 {
            let idx = board.idx(x, y);
            board.cells[idx].faction_id = 1;
            board.cells[idx].color_id = 5;
            board.cells[idx].layers = 1;
            if x == 11 && y == 9 {
                board.cells[idx].set_core(true);
            }
        }
    }
    // (12, 10) は勢力2の包囲中占領地（ticks=3）。(13, 10) は勢力1の1層占領地で、勢力2が奪っても依然包囲状態。
    let p1 = board.idx(12, 10);
    board.cells[p1].faction_id = 2;
    board.cells[p1].color_id = 10;
    board.cells[p1].layers = 1;
    let p2 = board.idx(13, 10);
    board.cell_encirclement.insert(
        p1,
        crate::board::CellEncirclement {
            owner_faction_id: 2,
            ticks: 3,
        },
    );

    board.mark_index_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        crate::db::upsert_encirclement_cells_in_tx(
            &mut tx,
            1,
            &[(p1, crate::board::CellEncirclement { owner_faction_id: 2, ticks: 3 })],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    board.clear_chunk_dirty_ids(&(0..board.total_chunks).collect::<Vec<_>>());

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    {
        let mut rules = state.game_rules.write();
        rules.supply_cut_abandon_ticks = 0;
        rules.encirclement_capture_ticks = 5;
    }
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (2, 'def', 'h', 50, 2, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, '攻撃国', 5, 1, 1, 12, 1, 1, ?), (2, 1, '防御国', 10, 2, 1, 2, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    let (fa, fb) = crate::db::war_pair(1, 2);
    sqlx::query("INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (1, ?, ?, ?)")
        .bind(fa)
        .bind(fb)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 勢力2が包囲ポケット内で補給のない (12, 10) から隣接する勢力1のマス (13, 10) を奪取しようとしても拒否される
    let blocked = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        2,
        ClientActionMsg {
            x: 13,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 10,
            confirm_war: None,
            expected_faction_id: Some(2),
            condition: None,
        },
    )
    .await;
    assert_eq!(blocked[1], STATUS_ERROR);

    // 包囲ポケットの (12, 10) は未変更のままメモリ・DB 双方で ticks=3 が維持されること
    let expected = crate::board::CellEncirclement {
        owner_faction_id: 2,
        ticks: 3,
    };
    let mem_enc = state.board.read().cell_encirclement.clone();
    let db_rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT cell_idx, owner_faction_id, ticks FROM cell_encirclement WHERE season_id = 1 ORDER BY cell_idx",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(db_rows, vec![(p1 as i64, 2, 3)]);
    assert_eq!(mem_enc.len(), 1);
    assert_eq!(mem_enc.get(&p1), Some(&expected));
    assert_eq!(state.board.read().cells[p2].faction_id, 1);

    // 2) 詳細表示 (GET /api/board/cell) も p1 の経過 3/5 を返すこと
    let detail_resp = crate::api::get_board_cell(
        axum::extract::ConnectInfo("127.0.0.1:12345".parse::<SocketAddr>().unwrap()),
        axum::extract::State(Arc::clone(&state)),
        axum::http::HeaderMap::new(),
        axum::extract::Query(crate::api::BoardCellQuery { x: 12, y: 10 }),
    )
    .await;
    let detail_bytes = axum::body::to_bytes(detail_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let detail_json: serde_json::Value = serde_json::from_slice(&detail_bytes).unwrap();
    assert_eq!(detail_json["supply_status"], "encircled", "detail={detail_json}");
    assert_eq!(detail_json["encirclement"]["ticks"], 3, "detail={detail_json}");
    assert_eq!(detail_json["encirclement"]["required_ticks"], 5, "detail={detail_json}");

    // 3) DB 再読込後も p1 に ticks=3 が永続化されていること
    let (reloaded, _) = crate::db::load_existing_board_only(&state.pool, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.cell_encirclement.get(&p1), Some(&expected));
    assert_eq!(reloaded.cell_encirclement.get(&p2), None);
}

// TS の一括見積もりと同じ角の配置で、確定した消費AP・経過・帰属を比較する。
#[tokio::test]
async fn batch_reencirclement_after_mixed_border_charges_full_ap() {
    for (cut, expected) in [(0, 10u16), (10, 6)] {
        let state = batch_discount_fixture().await;
        {
            let mut rules = state.game_rules.write();
            rules.encirclement_capture_ticks = 5;
            rules.supply_cut_abandon_ticks = cut;
        }
        state.cost_config.write().encirclement_attack_discount_pct = 45;
        let entry = crate::board::CellEncirclement { owner_faction_id: 2, ticks: 4 };
        {
            let mut terrain = vec![1;2500];
            terrain[51] = 0;
            let mut board = Board::from_terrain(50,50,&terrain);
            for (x,y,fid,core) in [
                (0,0,2,false),(1,0,3,false),(0,1,3,false),
                (2,0,1,true),(0,2,1,true),(8,8,3,true),(45,45,2,true),
            ] {
                let idx = board.idx(x,y);
                board.cells[idx].faction_id = fid;
                board.cells[idx].color_id = fid as u8;
                board.cells[idx].layers = if idx == 0 { 10 } else { 1 };
                board.cells[idx].set_core(core);
                board.mark_chunk_dirty(x,y);
            }
            board.cell_encirclement.insert(0,entry);
            *state.board.write() = board;
        }
        let mut tx = begin_immediate(&state.pool).await.unwrap();
        crate::db::upsert_encirclement_cells_in_tx(&mut tx,1,&[(0,entry)]).await.unwrap();
        for sql in [
            "UPDATE users SET ap=20 WHERE id=1",
            "UPDATE factions SET territory_count=2,core_count=CASE id WHEN 1 THEN 2 ELSE 1 END",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,ever_had_territory,created_at)
             VALUES(3,1,'E',3,4,3,1,1,'2026')",
            "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at)
             VALUES(1,1,3,1,'2026'),(1,2,3,3,'2026')",
        ] { sqlx::query(sql).execute(&mut *tx).await.unwrap(); }
        tx.commit().await.unwrap();
        let mut events = state.broadcast_tx.subscribe();
        let mut discount = None;
        for (x,y,cost) in [(1,0,1),(0,1,1),(0,0,expected)] {
            let (reply,_) = process_cell_action_batch_with_discount(
                &state,"127.0.0.1",1,ClientActionMsg {
                    x,y,mode:ActionMode::Paint,color_id:1,confirm_war:None,
                    expected_faction_id:None,condition:None,
                },false,101,&mut discount,None,
            ).await;
            assert_eq!(reply[1],STATUS_OK,"({x},{y}) {reply:?}");
            assert_eq!(u16::from_le_bytes([reply[8],reply[9]]),cost);
            if x == 1 {
                // 所有者も経過数も変わらない補給切れへの移行も次Tick前に通知する。
                let mut notified = false;
                while let Ok(frame) = events.try_recv() {
                    if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
                        let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
                        notified |= event["type"] == "encirclement_changed";
                    }
                }
                assert!(notified, "cut={cut}");
            }
            if x+y>0 {
                let ticks: Option<i64> = sqlx::query_scalar("SELECT ticks FROM cell_encirclement WHERE season_id=1 AND cell_idx=0")
                    .fetch_optional(&state.pool).await.unwrap();
                assert_eq!(ticks,(cut>0).then_some(4));
            }
        }
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id=1").fetch_one(&state.pool).await.unwrap();
        assert_eq!(ap,18-i64::from(expected));
        assert_eq!(state.board.read().cells[0].faction_id,1);
    }
}

use super::super::action::*;
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::{begin_immediate, init_memory_db};
use crate::map_gen::MapGenParams;
use crate::protocol::{ClientActionMsg, STATUS_ERROR, STATUS_OK};
use crate::season::SeasonPhase;
use crate::state::AppState;
use chrono::Utc;

#[tokio::test]
async fn recolor_action_marks_chunk_dirty_and_persists_on_flush() {
    let state = pending_recolor(init_memory_db().await.unwrap()).await;
    // flush_dirty_chunks 後は dirty_chunks が空になり、DB にも 12 が永続化されていること
    state.flush_dirty_chunks().await.unwrap();
    assert!(state.board.read().dirty_chunk_ids().is_empty());
    let (after_flush, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(after_flush.cells[after_flush.idx(10, 11)].color_id, 12);
}

async fn pending_recolor(pool: sqlx::SqlitePool) -> AppState {
    pending_recolor_with_neighbor(pool,false).await
}

async fn pending_recolor_with_neighbor(pool: sqlx::SqlitePool, owned:bool) -> AppState {
    let state = painted_board(pool, owned).await;
    recolor(&state).await;
    state
}

async fn painted_board(pool: sqlx::SqlitePool, owned: bool) -> AppState {
    let params = MapGenParams {
        width: 250, height: 250,
        land_ratio_pct: 50,
        continent_ratio_pct: 100,
        max_island_count: None,
        max_lake_count: None,
        max_lake_area_pct: 5,
        seed: 7,
    };
    let board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_recolor', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 9, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // まず自勢力セルを Paint して確定保存する（color_id=9）
    let paint_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(paint_reply[1], STATUS_OK);
    assert!(state.board.read().dirty_chunk_ids().is_empty());

    if owned {
        let result=process_cell_action_for_user(&state,"127.0.0.1",1,ClientActionMsg{
            x:11,y:11,mode:ActionMode::Paint,color_id:9,confirm_war:None,expected_faction_id:Some(1),condition:None,
        }).await;
        assert_eq!(result[1],STATUS_OK);
    }
    state
}

async fn recolor(state: &AppState) {
    // Recolor で色だけ 12 へ変更する（同期書き込みせず dirty_chunks に入るのみ）
    let expected_cid = state.board.read().chunk_id(10, 11);
    let recolor_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(recolor_reply[1], STATUS_OK);
    assert_eq!(state.board.read().dirty_chunk_ids(), vec![expected_cid]);

    // フラッシュ前は DB 上は元の 9 のまま
    let (before_flush, _) = crate::db::load_or_init_board(&state.pool, 1, None)
        .await
        .unwrap();
    assert_eq!(before_flush.cells[before_flush.idx(10, 11)].color_id, 9);

}

#[tokio::test]
async fn shutdown_during_published_tick_recording_keeps_recolor_and_one_log() {
    let path = std::env::temp_dir().join(format!("published-recolor-{}.db", rand::random::<u64>()));
    let state = std::sync::Arc::new(painted_board(crate::db::init_db(&path).await.unwrap(), false).await);
    let gate = state.timelapse_write_lock.lock().await;
    let st = state.clone();
    let tick = tokio::spawn(async move { st.execute_hourly_tick(true).await });
    let deadline = std::time::Duration::from_secs(10);
    tokio::time::timeout(deadline, async {
        while *state.manual_tick_offset.read() == 0 {
            assert!(!tick.is_finished());
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    recolor(&state).await;
    assert!(!tick.is_finished());
    state.trigger_shutdown();
    tokio::time::timeout(deadline, tick).await.unwrap().unwrap().unwrap();
    state.flush_dirty_chunks().await.unwrap();
    drop(gate);
    state.pool.close().await;
    drop(state);

    let pool = crate::db::init_db(&path).await.unwrap();
    let (board, params) = crate::db::load_or_init_board(&pool, 1, None).await.unwrap();
    assert_eq!(board.cells[board.idx(10, 11)].color_id, 12);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM player_logs WHERE summary='(10,11) 色変更'")
        .fetch_one(&pool).await.unwrap(), 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_pending_captures")
        .fetch_one(&pool).await.unwrap(), 1);
    let restored = AppState::new(test_config(), pool, board, params, 1);
    restored.recover_pending_timelapse_captures_on_startup().await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames")
        .fetch_one(&restored.pool).await.unwrap(), 1);
    restored.pool.close().await;
    crate::state::remove_test_db(&path).await;
}

#[tokio::test]
async fn tick_saves_recolor_and_its_log_before_tick_logs_even_after_retry() {
    for fail_once in [false, true] {
        let path = std::env::temp_dir().join(format!("tick-recolor-{}.db", rand::random::<u64>()));
        let state = pending_recolor(crate::db::init_db(&path).await.unwrap()).await;
        let summary = "(10,11) 色変更";
        if fail_once {
            sqlx::query("CREATE TRIGGER fail_tick BEFORE INSERT ON timelapse_pending_captures BEGIN SELECT RAISE(ABORT,'failed'); END")
                .execute(&state.pool).await.unwrap();
            assert!(state.execute_hourly_tick(true).await.is_err());
            assert_eq!(state.pending_recolor_logs.lock().len(), 1);
            let (board, _) = crate::db::load_or_init_board(&state.pool, 1, None).await.unwrap();
            assert_eq!(board.cells[board.idx(10, 11)].color_id, 9);
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM player_logs WHERE summary=?")
                .bind(summary).fetch_one(&state.pool).await.unwrap(), 0);
            sqlx::query("DROP TRIGGER fail_tick").execute(&state.pool).await.unwrap();
        }
        state.execute_hourly_tick(true).await.unwrap();
        assert!(state.pending_recolor_logs.lock().is_empty());
        assert!(state.board.read().dirty_chunk_ids().is_empty());
        state.pool.close().await;
        drop(state);

        let pool = crate::db::init_db(&path).await.unwrap();
        let (board, _) = crate::db::load_or_init_board(&pool, 1, None).await.unwrap();
        assert_eq!(board.cells[board.idx(10, 11)].color_id, 12);
        let logs: Vec<String> = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE summary=? OR (category='system' AND summary LIKE '%T#%') ORDER BY id",
        ).bind(summary).fetch_all(&pool).await.unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0], summary);
        pool.close().await;
        crate::state::remove_test_db(&path).await;
    }
}

#[tokio::test]
async fn recolor_rate_limiter_allows_relaxed_burst_then_throttles() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_recolor_rate', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 9, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // Paint で自勢力セルを作成（ip_limiter / account_limiter を 1 消費、recolor_limiter は未消費）
    let paint_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(paint_reply[1], STATUS_OK);

    // 1〜20回分のバーストを非同期DB処理による経過時間レースなしで同期消費し、21回目で通常制限拒否を検証する
    for i in 0..crate::board::DEFAULT_RECOLOR_BURST {
        assert_eq!(
            state.recolor_limiter.check_and_consume_with_rate(
                "1",
                crate::board::DEFAULT_RECOLOR_BURST as f64,
                crate::board::DEFAULT_RECOLOR_MAX_PER_SEC as f64,
                crate::board::DEFAULT_RECOLOR_PENALTY_THRESHOLD,
                std::time::Duration::from_secs(
                    crate::board::DEFAULT_RECOLOR_PENALTY_WINDOW_MINUTES as u64 * 60
                ),
            ),
            crate::auth::AdaptiveRateLimitResult::Allowed,
            "{}回目のトークン消費は成功するべきです",
            i + 1
        );
    }

    // 21回目は recolor_limiter (burst 20) で拒否される
    let throttled = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(throttled[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes([throttled[10], throttled[11]]) as usize;
    let err_msg = String::from_utf8(throttled[12..12 + msg_len].to_vec()).unwrap();
    assert!(
        err_msg.contains("色変更の操作が速すぎます"),
        "recolor_limiter のエラーメッセージが含まれるべきです: {}",
        err_msg
    );
}

#[tokio::test]
async fn dynamic_paint_and_recolor_rate_limits_apply_independently() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.paint_max_per_sec = 2;
        rules.paint_burst = 1;
        rules.recolor_max_per_sec = 5;
        rules.recolor_burst = 5;
    }

    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'p1', 'h', 100, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 9, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 通常塗り 1 回目は paint_burst=1 で成功
    let ok1 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(ok1[1], STATUS_OK);

    // 直後の 2 回目は通常塗りバースト超過で動的メッセージ付きのエラーになる
    let ng2 = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 12,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(ng2[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes([ng2[10], ng2[11]]) as usize;
    let err_msg = String::from_utf8(ng2[12..12 + msg_len].to_vec()).unwrap();
    assert!(
        err_msg.contains("最大 2 req/sec"),
        "動的な通常塗り上限メッセージが含まれるべきです: {}",
        err_msg
    );

    // 色変更は通常塗り上限（burst=1）に阻まれず独立して実行できる
    let recolor_ok = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(recolor_ok[1], STATUS_OK);
}

#[tokio::test]
async fn recolor_penalty_mode_activates_at_configured_threshold_and_returns_strict_message() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().recolor_penalty_threshold = 4;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_recolor_pen', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 9, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let paint_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(paint_reply[1], STATUS_OK);

    // 1〜4回目は成功し、4回目でしきい値到達により5分間厳格モードへ移行（残トークン0）
    for i in 0..4 {
        let color_id = if i % 2 == 0 { 12 } else { 13 };
        let reply = process_cell_action_for_user(
            &state,
            "127.0.0.1",
            1,
            ClientActionMsg {
                x: 10,
                y: 11,
                mode: ActionMode::Recolor,
                color_id,
                confirm_war: None, expected_faction_id: None, condition: None,
            },
        )
        .await;
        assert_eq!(reply[1], STATUS_OK, "{}回目は成功するべきです", i + 1);
    }

    // 5回目は 5分間レート制限強化エラーを返す
    let strict_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 14,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(strict_reply[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes([strict_reply[10], strict_reply[11]]) as usize;
    let err_msg = String::from_utf8(strict_reply[12..12 + msg_len].to_vec()).unwrap();
    assert!(
        err_msg.contains("5分間レート制限を強化しています"),
        "厳格化メッセージが含まれるべきです: {}",
        err_msg
    );
}

#[tokio::test]
async fn recolor_global_rate_limit_throttles_across_users() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().recolor_global_max_per_sec = 2;

    let now = Utc::now().to_rfc3339();
    for (uid, name) in [(1, "u_g1"), (2, "u_g2")] {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 1, ?)")
            .bind(uid)
            .bind(name)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_member_recolor, created_at) VALUES (1, 1, 'F1', 9, 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let paint_reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 9,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(paint_reply[1], STATUS_OK);

    // グローバル枠(2)を同期消費し、別ユーザー(uid=2)のRecolorが全体上限で拒否されることを検証する
    assert!(state.recolor_global_limiter.check_and_consume_with_rate("global", 2.0, 2.0));
    assert!(state.recolor_global_limiter.check_and_consume_with_rate("global", 2.0, 2.0));

    let blocked = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        2,
        ClientActionMsg {
            x: 10,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(blocked[1], STATUS_ERROR);
    let msg_len = u16::from_le_bytes([blocked[10], blocked[11]]) as usize;
    let err_msg = String::from_utf8(blocked[12..12 + msg_len].to_vec()).unwrap();
    assert!(
        err_msg.contains("サーバー全体で色変更が集中しているため"),
        "グローバル上限エラーが含まれるべきです: {}",
        err_msg
    );
}

#[tokio::test]
async fn recolor_checks_faction_policy_and_member_permission_with_cooldown_log() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(7);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    for (uid, name) in [(1, "rc_leader"), (2, "rc_vice"), (3, "rc_perm"), (4, "rc_plain")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 1, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    // 一般メンバーの自由色変更を禁止 (allow_member_recolor = 0)
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_member_recolor, created_at) VALUES (1, 1, 'F_RC', 5, 1, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 1, ?), (1, 3, 0, ?), (1, 4, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // リーダーが自領土を2マス塗る
    for (x, y) in [(10, 10), (11, 10)] {
        let r = process_cell_action_for_user(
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
        )
        .await;
        assert_eq!(r[1], STATUS_OK);
    }

    // 一般メンバー (uid=4) は allow_member_recolor=0 で拒否 -> STATUS_ERROR
    let denied = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        4,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(denied[1], STATUS_ERROR);

    // 副主 (uid=2) -> STATUS_OK、かつ勢力内限定ログが1件記録される
    let vice_ok1 = process_cell_action_for_user(
        &state,
        "127.0.0.5",
        2,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 12,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(vice_ok1[1], STATUS_OK);

    // 60秒以内の2回目 Recolor は成功するがログは重複記録されない
    let vice_ok2 = process_cell_action_for_user(
        &state,
        "127.0.0.5",
        2,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 13,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(vice_ok2[1], STATUS_OK);

    // 再着色ログは盤面チャンクと同一TXでフラッシュ保存されるため、フラッシュ後に1件のみ記録されていることを確認
    state.flush_dirty_chunks().await.unwrap();
    let recolor_logs: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, visibility FROM player_logs WHERE season_id = 1 AND summary LIKE '%色変更'",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(recolor_logs, vec![(2, crate::db::LOG_VISIBILITY_FACTION)]);

    // allow_member_recolor = 1 にすると一般メンバー (uid=3) も STATUS_OK
    sqlx::query("UPDATE factions SET allow_member_recolor = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let member_ok = process_cell_action_for_user(
        &state,
        "127.0.0.3",
        3,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 14,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(member_ok[1], STATUS_OK);
}

#[tokio::test]
async fn paint_colored_respects_recolor_permissions_and_reinforce_color_rules() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(250, 250, &vec![1u8; 250 * 250]);
    // 勢力1の本拠地 (10,10) と隣接する敵勢力2のマス (13,10) を用意
    let i1 = board.idx(10, 10);
    board.cells[i1].faction_id = 1;
    board.cells[i1].color_id = 5;
    board.cells[i1].layers = 1;
    board.cells[i1].set_core(true);
    let i2 = board.idx(13, 10);
    board.cells[i2].faction_id = 2;
    board.cells[i2].color_id = 9;
    board.cells[i2].layers = 1;
    board.cells[i2].set_core(true);
    board.mark_chunk_dirty(10, 10);
    board.mark_chunk_dirty(13, 10);

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    for (uid, name, fid) in [
        (1i64, "leader", 1i64),
        (2, "vice", 1),
        (3, "permitted", 1),
        (4, "plain", 1),
        (5, "enemy_leader", 2),
    ] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, allow_member_recolor, created_at) VALUES (1, 1, 'F1', 5, 1, 0, ?), (2, 1, 'F2', 9, 5, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (1, 2, 1, ?), (1, 3, 0, ?), (1, 4, 0, ?), (2, 5, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .bind(&now)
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

    // 1. カラーIDは u8 全域 (0..=255) が有効なため、範囲外IDの拒否検証はパレット色数との整合確認に置き換える
    assert_eq!(crate::palette::PALETTE_SIZE, 256);

    // 2. 権限なし一般メンバー (uid=4) の PaintColored は拒否され AP が減らない
    let denied = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        4,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 21,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(denied[1], STATUS_ERROR);
    let ap_plain_after_deny: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 4")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_plain_after_deny, 30);

    // 3. 権限なし一般メンバーでも通常の Paint（勢力色）は成功する
    let plain_ok = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        4,
        ClientActionMsg {
            x: 11,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 0,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(plain_ok[1], STATUS_OK);
    {
        let b = state.board.read();
        let c = b.cells[b.idx(11, 11)];
        assert_eq!(c.faction_id, 1);
        assert_eq!(c.color_id, 5);
    }

    // 4. 勢力主 (uid=1) で空き地 (11,10) を指定色 22 で塗る
    let perm_ok = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 22,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(perm_ok[1], STATUS_OK);
    {
        let b = state.board.read();
        let c = b.cells[b.idx(11, 10)];
        assert_eq!(c.faction_id, 1);
        assert_eq!(c.color_id, 22);
        assert_eq!(c.layers, 1);
    }

    // 5. 通常 Paint で (11,10) を重ね塗りしても既存カスタム色 22 が維持される
    let reinforce_keep = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        4,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 0,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reinforce_keep[1], STATUS_OK);
    {
        let b = state.board.read();
        let c = b.cells[b.idx(11, 10)];
        assert_eq!(c.layers, 2);
        assert_eq!(c.color_id, 22);
    }

    // 6. 副主 (uid=2) が PaintColored で (11,10) を重ね塗りし指定色 35 へ上書き
    let vice_override = process_cell_action_for_user(
        &state,
        "127.0.0.4",
        2,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 35,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(vice_override[1], STATUS_OK);
    {
        let b = state.board.read();
        let c = b.cells[b.idx(11, 10)];
        assert_eq!(c.layers, 3);
        assert_eq!(c.color_id, 35);
    }

    // 7. リーダー (uid=1) がまず隣接空き地 (12,10) を塗り、敵地 (13,10) を PaintColored(44) で奪取
    let bridge = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 41,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(bridge[1], STATUS_OK);
    let capture = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 13,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 44,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(capture[1], STATUS_OK);
    {
        let b = state.board.read();
        let c = b.cells[b.idx(13, 10)];
        assert_eq!(c.faction_id, 1);
        assert_eq!(c.color_id, 44);
    }

    // 8. DB チャンク永続化にもカスタム色 (35, 44) が反映されていることを確認
    let cid = state.board.read().chunk_id(11, 10) as i64;
    let blob: Vec<u8> = sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = ?")
        .bind(cid)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    let mut verify_board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    verify_board.load_chunk_bytes(cid as usize, &blob).unwrap();
    assert_eq!(verify_board.cells[verify_board.idx(11, 10)].color_id, 35);
    assert_eq!(verify_board.cells[verify_board.idx(13, 10)].color_id, 44);

    // 9. allow_member_recolor = 1 に変更すると一般メンバー (uid=4) も PaintColored が使える
    sqlx::query("UPDATE factions SET allow_member_recolor = 1 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let allow_all_ok = process_cell_action_for_user(
        &state,
        "127.0.0.2",
        4,
        ClientActionMsg {
            x: 14,
            y: 10,
            mode: ActionMode::PaintColored,
            color_id: 52,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(allow_all_ok[1], STATUS_OK);
    assert_eq!(
        state.board.read().cells[state.board.read().idx(14, 10)].color_id,
        52
    );
}

#[tokio::test]
async fn normal_paint_commits_same_chunk_recolor_log_only_on_success() {
    check_chunk_commit(0).await;
}

#[tokio::test]
async fn abandon_commits_same_chunk_recolor_log_only_on_success() {
    check_chunk_commit(1).await;
}

#[tokio::test]
async fn cession_commits_same_chunk_recolor_log_only_on_success() {
    check_chunk_commit(2).await;
}

#[tokio::test]
async fn founding_commits_same_chunk_recolor_log_only_on_success() {
    check_chunk_commit(3).await;
}

async fn check_chunk_commit(op: u8) {
    use crate::api::*;
    use axum::{
        extract::{ConnectInfo, Path, State},
        Json,
    };
    async fn body(res: axum::response::Response) -> serde_json::Value {
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 65536).await.unwrap();
        assert!(
            status.is_success(),
            "{status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    let path = std::env::temp_dir().join(format!("paint-recolor-{}.db", rand::random::<u64>()));
    // 定期タスクを起動せず、フラッシュ前の同一チャンクを確実に操作する。
    let state =
        pending_recolor_with_neighbor(crate::db::init_db(&path).await.unwrap(), op == 1 || op == 2)
            .await;
    // 別チャンクの初回記録は通常塗りで巻き込まず、次の定期保存に残す。
    {
        let mut board = state.board.write();
        let x = board.idx(10, 11);
        let remote = board.idx(80, 11);
        board.cells[remote] = board.cells[x];
    }
    state.recolor_log_cooldown.insert(
        (1, 1),
        std::time::Instant::now() - std::time::Duration::from_secs(61),
    );
    let remote = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 80,
            y: 11,
            mode: ActionMode::Recolor,
            color_id: 13,
            confirm_war: None,
            expected_faction_id: Some(1),
            condition: None,
        },
    )
    .await;
    assert_eq!(remote[1], STATUS_OK);
    let state = std::sync::Arc::new(state);
    let addr = "127.0.0.1:12345".parse().unwrap();
    let headers = |uid: i64| {
        let token = format!("chunk{uid}");
        let mut h = axum::http::HeaderMap::new();
        h.insert("authorization", format!("Bearer {token}").parse().unwrap());
        h.insert(
            "x-logout-id",
            crate::auth::hash_session_token(&format!("logout:{token}"))
                .parse()
                .unwrap(),
        );
        h.insert("x-expected-user-id", uid.to_string().parse().unwrap());
        let fid = if uid == 3 { 0 } else { uid };
        h.insert("x-expected-faction-id", fid.to_string().parse().unwrap());
        h
    };
    let spans = vec![[11, 11, 11]];
    for sql in [
        "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES(2,'f2','h',100,2,'2026'),(3,'f3','h',100,0,'2026')",
        "UPDATE factions SET territory_count=2,core_count=1,ever_had_territory=1 WHERE id=1",
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,ever_had_territory,created_at) VALUES(2,1,'F2',2,2,1,1,1,'2026')",
        "INSERT OR IGNORE INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'2026'),(2,2,'2026')"
    ] {sqlx::query(sql).execute(&state.pool).await.unwrap();}
    for uid in 1..=3 {
        sqlx::query("INSERT INTO sessions(token,user_id,expires_at_unix,created_at) VALUES(?,?,unixepoch()+3600,?)")
            .bind(crate::auth::hash_session_token(&format!("chunk{uid}"))).bind(uid).bind(crate::db::now_rfc3339()).execute(&state.pool).await.unwrap();
    }
    if op == 1 || op == 2 {
        let mut b = state.board.write();
        let x = b.idx(10, 11);
        let y = b.idx(11, 11);
        let z = b.idx(12, 11);
        b.cells[x].set_core(true);
        b.cells[y].faction_id = 1;
        b.cells[y].set_core(false);
        b.cells[z] = b.cells[x];
        b.cells[z].faction_id = 2;
        b.cells[z].color_id = 2;
        b.mark_chunk_dirty(11, 11);
    }
    let token = if op == 1 {
        body(
            preview_abandon_territory(
                ConnectInfo(addr),
                State(state.clone()),
                headers(1),
                Path(1),
                Json(AbandonPreviewPayload {
                    spans: spans.clone(),
                }),
            )
            .await,
        )
        .await["preview_token"]
            .as_str()
            .unwrap()
            .to_owned()
    } else {
        String::new()
    };
    let id = if op == 2 {
        body(
            propose_cession(
                ConnectInfo(addr),
                State(state.clone()),
                headers(1),
                Json(CessionProposePayload {
                    target_faction_id: 2,
                    mode: "partial".into(),
                    spans: spans.clone(),
                    expected_core_count: Some(0),
                }),
            )
            .await,
        )
        .await["id"]
            .as_i64()
            .unwrap()
    } else {
        0
    };
    let paint = || async {
        let res = match op {
            1 => {
                confirm_abandon_territory(
                    ConnectInfo(addr),
                    State(state.clone()),
                    headers(1),
                    Path(1),
                    Json(AbandonConfirmPayload {
                        spans: spans.clone(),
                        preview_token: token.clone(),
                    }),
                )
                .await
            }
            2 => {
                respond_cession(
                    ConnectInfo(addr),
                    State(state.clone()),
                    headers(2),
                    Path(id),
                    Json(CessionRespondPayload {
                        accept: true,
                        expire_if_empty: false,
                        confirmation_token: None,
                        accepted_debt_floor: None,
                    }),
                )
                .await
            }
            3 => {
                create_faction(
                    ConnectInfo(addr),
                    State(state.clone()),
                    headers(3),
                    Json(CreateFactionPayload {
                        name: "New".into(),
                        color_id: 3,
                        x: Some(11),
                        y: Some(11),
                        expected_ap_cost: None,
                    }),
                )
                .await
            }
            _ => {
                return process_cell_action_for_user(
                    &state,
                    "127.0.0.1",
                    1,
                    ClientActionMsg {
                        x: 11,
                        y: 11,
                        mode: ActionMode::Paint,
                        color_id: 9,
                        confirm_war: None,
                        expected_faction_id: Some(1),
                        condition: None,
                    },
                )
                .await[1]
            }
        };
        if res.status().is_server_error() {
            return STATUS_ERROR;
        }
        body(res).await;
        STATUS_OK
    };
    sqlx::query("CREATE TRIGGER fail_recolor BEFORE INSERT ON player_logs WHEN NEW.summary='(10,11) 色変更' BEGIN SELECT RAISE(ABORT,'failed'); END")
        .execute(&state.pool).await.unwrap();
    assert_eq!(paint().await, STATUS_ERROR);
    assert_eq!(state.pending_recolor_logs.lock().len(), 2);
    let reader = crate::db::init_db(&path).await.unwrap();
    let (b, _) = crate::db::load_or_init_board(&reader, 1, None)
        .await
        .unwrap();
    assert_eq!(b.cells[b.idx(10, 11)].color_id, 9);
    assert_eq!(
        b.cells[b.idx(11, 11)].faction_id,
        u16::from(op == 1 || op == 2)
    );
    sqlx::query("DROP TRIGGER fail_recolor")
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(paint().await, STATUS_OK);
    assert_eq!(state.pending_recolor_logs.lock().len(), 1);
    assert_eq!(
        state.pending_recolor_logs.lock()[0].summary,
        "(80,11) 色変更"
    );
    let count = "SELECT count(*) FROM player_logs WHERE summary='(10,11) 色変更'";
    let (b, _) = crate::db::load_or_init_board(&reader, 1, None)
        .await
        .unwrap();
    assert_eq!(b.cells[b.idx(10, 11)].color_id, 12);
    assert_eq!(b.cells[b.idx(11, 11)].faction_id, [1, 0, 2, 3][op as usize]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&reader)
            .await
            .unwrap(),
        1
    );
    assert_ne!(b.cells[b.idx(80, 11)].color_id, 13);
    reader.close().await;
    state.flush_dirty_chunks().await.unwrap();
    state.pool.close().await;
    let reopened = crate::db::init_db(&path).await.unwrap();
    let (b, _) = crate::db::load_or_init_board(&reopened, 1, None)
        .await
        .unwrap();
    assert_eq!(b.cells[b.idx(10, 11)].color_id, 12);
    assert_eq!(b.cells[b.idx(80, 11)].color_id, 13);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&reopened)
            .await
            .unwrap(),
        1
    );
    reopened.close().await;
    crate::state::remove_test_db(&path).await;
}

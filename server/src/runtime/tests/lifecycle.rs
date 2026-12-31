use super::super::lifecycle::*;
use super::super::router::*;
use super::super::startup::*;
use super::super::tasks::*;
use super::{call_router, temp_bootstrap_config, test_config_with_origins};
use crate::board::Board;
use crate::db;
use crate::map_gen::MapGenParams;
use crate::season::{self, SeasonSchedule};
use crate::state::AppState;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use chrono::Utc;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn shutdown_middleware_rejects_mutating_requests_with_503_but_allows_get() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let mut app = build_app_router(Arc::clone(&state));

    // 稼働中は状態変更系 (POST /api/auth/logout) が 503 にならないこと
    let active_post = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/logout")
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .body(Body::empty())
        .unwrap();
    let active_resp = call_router(&mut app, active_post).await;
    assert_ne!(active_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // シャットダウン中は POST が 503 を返し、GET (/api/season/status) は通過すること
    state.trigger_shutdown();
    let shutdown_post = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/logout")
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .body(Body::empty())
        .unwrap();
    let shutdown_post_resp = call_router(&mut app, shutdown_post).await;
    assert_eq!(shutdown_post_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    let mut shutdown_get = Request::builder()
        .method(Method::GET)
        .uri("/api/season/status")
        .body(Body::empty())
        .unwrap();
    shutdown_get
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            12345,
        ))));
    let shutdown_get_resp = call_router(&mut app, shutdown_get).await;
    assert_eq!(shutdown_get_resp.status(), StatusCode::OK);
}
#[tokio::test]
async fn drive_server_waits_for_serve_fut_after_bg_tasks_exit_on_shutdown() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let mut shutdown_wait_rx = state.subscribe_shutdown();
    let serve_completed = Arc::new(AtomicBool::new(false));
    let serve_completed_c = Arc::clone(&serve_completed);

    let make_bg = |st: Arc<AppState>| {
        let mut rx = st.subscribe_shutdown();
        tokio::spawn(async move {
            wait_for_shutdown_watch(&mut rx).await;
        })
    };
    let mut t1 = make_bg(Arc::clone(&state));
    let mut t2 = make_bg(Arc::clone(&state));
    let mut t3 = make_bg(Arc::clone(&state));
    let mut t4 = make_bg(Arc::clone(&state));
    let mut t5 = make_bg(Arc::clone(&state));
    let mut t6 = make_bg(Arc::clone(&state));

    let st_trigger = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        st_trigger.trigger_shutdown();
    });

    let mut serve_rx = state.subscribe_shutdown();
    let serve_fut = async move {
        wait_for_shutdown_watch(&mut serve_rx).await;
        // BG タスクが即座に終了した後も進行中 HTTP 完了まで少し時間がかかる状況を再現
        tokio::time::sleep(Duration::from_millis(80)).await;
        serve_completed_c.store(true, Ordering::Release);
        Ok(())
    };

    let super::lifecycle::TaskExit { task1_done: d1, task2_done: d2, task3_done: d3, task4_done: d4, task5_done: d5, task6_done: d6, abnormal_bg_exit: abnormal } = drive_server_with_bg_tasks(
        serve_fut,
        &state,
        &mut shutdown_wait_rx,
        &mut t1,
        &mut t2,
        &mut t3,
        &mut t4,
        &mut t5,
        &mut t6,
        Duration::from_secs(2),
    )
    .await;

    assert!(d1 && d2 && d3 && d4 && d5 && d6);
    assert!(!abnormal);
    assert!(
        serve_completed.load(Ordering::Acquire),
        "BGタスクが先に終了しても serve_fut の完了まで待機する必要があります"
    );
}
#[tokio::test]
async fn drive_server_triggers_shutdown_when_bg_task_exits_unexpectedly() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let mut shutdown_wait_rx = state.subscribe_shutdown();
    let serve_completed = Arc::new(AtomicBool::new(false));
    let serve_completed_c = Arc::clone(&serve_completed);

    let mut t1 = tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
    });
    let make_bg = |st: Arc<AppState>| {
        let mut rx = st.subscribe_shutdown();
        tokio::spawn(async move {
            wait_for_shutdown_watch(&mut rx).await;
        })
    };
    let mut t2 = make_bg(Arc::clone(&state));
    let mut t3 = make_bg(Arc::clone(&state));
    let mut t4 = make_bg(Arc::clone(&state));
    let mut t5 = make_bg(Arc::clone(&state));
    let mut t6 = make_bg(Arc::clone(&state));

    let mut serve_rx = state.subscribe_shutdown();
    let serve_fut = async move {
        wait_for_shutdown_watch(&mut serve_rx).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        serve_completed_c.store(true, Ordering::Release);
        Ok(())
    };

    let super::lifecycle::TaskExit { task1_done: d1, abnormal_bg_exit: abnormal, .. } = drive_server_with_bg_tasks(
        serve_fut,
        &state,
        &mut shutdown_wait_rx,
        &mut t1,
        &mut t2,
        &mut t3,
        &mut t4,
        &mut t5,
        &mut t6,
        Duration::from_secs(2),
    )
    .await;

    assert!(d1);
    assert!(abnormal);
    assert!(!state.are_bg_tasks_alive());
    assert!(state.is_shutting_down());
    assert!(serve_completed.load(Ordering::Acquire));
}
#[tokio::test]
async fn account_peaks_survive_restart_with_gaps_and_expire_after_seven_days() {
    let pool = db::init_memory_db().await.unwrap();
    let base_minute: i64 = 30_000_000;
    let new_state = |minute: i64| {
        let state = AppState::new(
            test_config_with_origins(vec![]), pool.clone(),
            Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
            MapGenParams::default_with_seed(1), 1,
        );
        state.access_minute_override.store(minute, Ordering::Relaxed);
        state
    };
    sqlx::query("INSERT INTO account_access_stats VALUES (?, 99), (?, 12), (?, 13), (?, 4), (?, 0)")
        .bind(base_minute - 10_080)
        .bind(base_minute - 10_079)
        .bind(base_minute - 10_078)
        .bind(base_minute - 4)
        .bind(base_minute - 2)
        .execute(&pool).await.unwrap();

    let state = new_state(base_minute);
    state.restore_access_stats().await.unwrap();
    state.record_account_presence(state.map_generation.load(Ordering::Acquire), true);
    state.flush_access_stats().await.unwrap();
    state.record_account_presence(state.map_generation.load(Ordering::Acquire), true);
    state.flush_access_stats().await.unwrap();
    drop(state);

    let restarted = new_state(base_minute);
    restarted.restore_access_stats().await.unwrap();
    restarted.record_account_presence(restarted.map_generation.load(Ordering::Acquire), true);
    restarted.flush_access_stats().await.unwrap();
    let (start, peaks) = restarted.account_access_stats();
    assert_eq!(peaks.len(), 10_080);
    assert_eq!(start, (base_minute - 10_079) * 60);
    assert_eq!(peaks[0], Some(12));
    assert_eq!(peaks[1], Some(13));
    assert_eq!(peaks[2], None);
    assert_eq!(&peaks[10_075..10_079], &[Some(4), None, Some(0), None]);
    assert_eq!(peaks[10_079], Some(2));
    let rows: (i64, i64, i64) = sqlx::query_as(
        "SELECT MIN(unix_minute),
                SUM(CASE WHEN unix_minute = ? THEN 1 ELSE 0 END),
                MAX(CASE WHEN unix_minute = ? THEN peak END)
         FROM account_access_stats",
    )
    .bind(base_minute - 10_080)
    .bind(base_minute)
    .fetch_one(&pool).await.unwrap();
    assert_eq!(rows, (base_minute - 10_079, 0, 2));

    // 1分進めると、それまで最古だった n-10079 が失効し n-10078 が先頭になる。
    restarted.access_minute_override.store(base_minute + 1, Ordering::Relaxed);
    restarted.flush_access_stats().await.unwrap();
    let (start_next, peaks_next) = restarted.account_access_stats();
    assert_eq!(peaks_next.len(), 10_080);
    assert_eq!(start_next, (base_minute - 10_078) * 60);
    assert_eq!(peaks_next[0], Some(13));
    assert_eq!(peaks_next[1], None);
    let after: (i64, i64) = sqlx::query_as(
        "SELECT MIN(unix_minute),
                SUM(CASE WHEN unix_minute <= ? THEN 1 ELSE 0 END)
         FROM account_access_stats",
    )
    .bind(base_minute - 10_079)
    .fetch_one(&pool).await.unwrap();
    assert_eq!(after, (base_minute - 10_078, 0));
}
#[tokio::test]
async fn serve_and_shutdown_flushes_dirty_chunks_and_closes_pool_cleanly() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let idx = board.idx(2, 2);
    board.cells[idx].faction_id = 7;
    board.cells[idx].layers = 1;
    board.mark_chunk_dirty(2, 2);
    let state = Arc::new(AppState::new(test_config_with_origins(vec![]), pool, board, params, 1));
    let app = build_app_router(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();

    let spawn_waiter = |mut rx: tokio::sync::watch::Receiver<bool>| {
        tokio::spawn(async move {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
    };
    let bg_tasks = super::super::tasks::BackgroundTasks {
        task1: spawn_waiter(state.shutdown_tx.subscribe()),
        task2: spawn_waiter(state.shutdown_tx.subscribe()),
        task3: spawn_waiter(state.shutdown_tx.subscribe()),
        task4: spawn_waiter(state.shutdown_tx.subscribe()),
        task5: spawn_waiter(state.shutdown_tx.subscribe()),
        task6: spawn_waiter(state.shutdown_tx.subscribe()),
    };

    let shutdown_tx = state.shutdown_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        let _ = shutdown_tx.send(true);
    });

    let abnormal = super::lifecycle::serve_and_shutdown(
        listener,
        app,
        Arc::clone(&state),
        bg_tasks,
    )
    .await;
    assert!(!abnormal, "正常シャットダウン時は abnormal_bg_exit=false であること");
    assert!(
        state.board.write().take_dirty_chunks().is_empty(),
        "シャットダウン時にダーティチャンクがフラッシュされること"
    );
    assert!(
        state.pool.is_closed(),
        "シャットダウン完了時に SQLite プールがクローズされていること"
    );
}
#[tokio::test]
async fn season_rollover_flushes_pending_batch_logs_for_offline_and_live_switch_but_regenerate_discards() {
    let (temp_dir, cfg) = temp_bootstrap_config("pending_batch_rollover");
    let default_schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let t_cycle1 = season::cycle_start_utc(1, default_schedule) + chrono::Duration::hours(2);
    let t_cycle2 = season::cycle_start_utc(2, default_schedule) + chrono::Duration::hours(2);

    let seed_pending = |season_id: i64, seg: &str, x: u16| {
        serde_json::json!({
            "batch_id": 1,
            "segment_id": seg,
            "season_id": season_id,
            "map_generation": 0,
            "user_id": 1,
            "username": "alice",
            "faction_id": 1,
            "faction_name": "Alpha",
            "x": x,
            "y": 5,
            "kind": "ClaimNeutral",
            "cost": 1,
            "target_faction_id": 0,
            "target_faction_name": null,
            "defender_extinct": false,
            "defender_recipients": [],
            "single_summary": format!("aliceが({}, 5)を塗った", x)
        })
        .to_string()
    };

    // 1. 停止中（起動時）のシーズン切替: シーズン1の未集約ログが1件に確定されてからリセットされること
    let ctx1 = bootstrap_server_with_clock(cfg.clone(), move || t_cycle1)
        .await
        .expect("シーズン1初回起動が成功すること");
    let s1 = ctx1.state.current_season_id();
    db::save_setting(
        &ctx1.state.pool,
        &format!("{}offline_1", crate::ws::PENDING_BATCH_LOG_PREFIX),
        &seed_pending(s1, "seg_offline", 10),
    )
    .await
    .unwrap();
    db::save_setting(
        &ctx1.state.pool,
        &format!("{}offline_2", crate::ws::PENDING_BATCH_LOG_PREFIX),
        &seed_pending(s1, "seg_offline", 11),
    )
    .await
    .unwrap();
    ctx1.state.pool.close().await;
    drop(ctx1);

    let ctx2 = bootstrap_server_with_clock(cfg.clone(), move || t_cycle2)
        .await
        .expect("停止中シーズン切替起動が成功すること");
    let s2 = ctx2.state.current_season_id();
    assert_eq!(s2, s1 + 1);
    let s1_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'territory' AND username = 'alice'",
    )
    .bind(s1)
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(s1_logs, 1, "停止中シーズン切替で前シーズンの未集約ログが1件に確定公開されること");
    let remaining_pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM game_settings WHERE key LIKE ?",
    )
    .bind(format!("{}%", crate::ws::PENDING_BATCH_LOG_PREFIX))
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_pending, 0, "確定公開後に未公開一時キーが残らないこと");

    // 2. 稼働中のシーズン切替: 現在シーズンの未集約ログが1件に確定されてから次シーズンへ切り替わること
    db::save_setting(
        &ctx2.state.pool,
        &format!("{}live_1", crate::ws::PENDING_BATCH_LOG_PREFIX),
        &seed_pending(s2, "seg_live", 20),
    )
    .await
    .unwrap();
    ctx2.state.game_rules.write().season_origin_month = 202001;
    let now_cycle = season::compute_cycle_id(Utc::now(), ctx2.state.current_schedule());
    assert!(now_cycle >= 2);
    ctx2.state
        .season_cycle_id
        .store(now_cycle - 1, Ordering::Release);
    let rolled = ctx2.state.check_season_rollover().await.unwrap();
    assert!(rolled, "稼働中シーズン切替が成功すること");
    let s3 = ctx2.state.current_season_id();
    assert!(s3 > s2);
    let s2_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'territory' AND username = 'alice'",
    )
    .bind(s2)
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(s2_logs, 1, "稼働中シーズン切替で前シーズンの未集約ログが1件に確定公開されること");

    // 3. 通常のマップ再生成では未集約ログは公開せず破棄されること
    db::save_setting(
        &ctx2.state.pool,
        &format!("{}regen_1", crate::ws::PENDING_BATCH_LOG_PREFIX),
        &seed_pending(s3, "seg_regen", 30),
    )
    .await
    .unwrap();
    ctx2.state
        .regenerate_map(MapGenParams::default_with_seed(99))
        .await
        .unwrap();
    let s3_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'territory' AND username = 'alice'",
    )
    .bind(s3)
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(s3_logs, 0, "通常のマップ再生成では未集約ログを公開せず破棄すること");
    let remaining_after_regen: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM game_settings WHERE key LIKE ?",
    )
    .bind(format!("{}%", crate::ws::PENDING_BATCH_LOG_PREFIX))
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(remaining_after_regen, 0);

    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn serve_and_shutdown_reports_abnormal_on_shutdown_task_panic_flush_failure_and_busy_wal() {
    assert!(is_wal_checkpoint_complete(0, 10, 10));
    assert!(is_wal_checkpoint_complete(0, 0, 0));
    assert!(!is_wal_checkpoint_complete(1, 10, 10), "busy != 0 は完了扱いしないこと");
    assert!(!is_wal_checkpoint_complete(0, 10, 9), "未統合フレームが残る場合は完了扱いしないこと");

    let all_clean = [TaskWaitOutcome::Clean; 5];
    assert!(!should_report_shutdown_abnormal(false, &all_clean, false, false));
    assert!(should_report_shutdown_abnormal(true, &all_clean, false, false));
    assert!(should_report_shutdown_abnormal(false, &all_clean, true, false));
    assert!(should_report_shutdown_abnormal(false, &all_clean, false, true));
    for idx in 0..5 {
        let mut aborted = all_clean;
        aborted[idx] = TaskWaitOutcome::TimedOutAborted;
        assert!(
            should_report_shutdown_abnormal(false, &aborted, false, false),
            "task{} の強制中断が異常終了に集約されること",
            idx + 1
        );
        let mut failed = all_clean;
        failed[idx] = TaskWaitOutcome::Failed;
        assert!(
            should_report_shutdown_abnormal(false, &failed, false, false),
            "task{} の異常終了が異常終了に集約されること",
            idx + 1
        );
    }

    // 1. シャットダウン中のBGタスクパニックが非ゼロ終了フラグに伝播すること
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = build_app_router(Arc::clone(&state));
    let mut rx1 = state.subscribe_shutdown();
    let mut rx2 = state.subscribe_shutdown();
    let mut rx3 = state.subscribe_shutdown();
    let mut rx4 = state.subscribe_shutdown();
    let mut rx5 = state.subscribe_shutdown();
    let mut rx6 = state.subscribe_shutdown();
    let bg = BackgroundTasks {
        task1: tokio::spawn(async move {
            wait_for_shutdown_watch(&mut rx1).await;
            panic!("shutdown panic in task1");
        }),
        task2: tokio::spawn(async move { wait_for_shutdown_watch(&mut rx2).await }),
        task3: tokio::spawn(async move { wait_for_shutdown_watch(&mut rx3).await }),
        task4: tokio::spawn(async move { wait_for_shutdown_watch(&mut rx4).await }),
        task5: tokio::spawn(async move { wait_for_shutdown_watch(&mut rx5).await }),
        task6: tokio::spawn(async move { wait_for_shutdown_watch(&mut rx6).await }),
    };
    let trigger_state = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger_state.trigger_shutdown();
    });
    let abnormal = serve_and_shutdown(listener, app, state, bg).await;
    assert!(abnormal, "シャットダウン中のタスク異常は非ゼロ終了として報告されるべきです");

    // 2. 最終ダーティチャンク保存の失敗が非ゼロ終了フラグに伝播すること
    let pool2 = db::init_memory_db().await.unwrap();
    let params2 = MapGenParams::default_with_seed(1);
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    board2.mark_chunk_dirty(0, 0);
    let state2 = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool2,
        board2,
        params2,
        1,
    ));
    sqlx::query("DROP TABLE chunks")
        .execute(&state2.pool)
        .await
        .unwrap();
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app2 = build_app_router(Arc::clone(&state2));
    let mut srx1 = state2.subscribe_shutdown();
    let mut srx2 = state2.subscribe_shutdown();
    let mut srx3 = state2.subscribe_shutdown();
    let mut srx4 = state2.subscribe_shutdown();
    let mut srx5 = state2.subscribe_shutdown();
    let mut srx6 = state2.subscribe_shutdown();
    let bg2 = BackgroundTasks {
        task1: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx1).await }),
        task2: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx2).await }),
        task3: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx3).await }),
        task4: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx4).await }),
        task5: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx5).await }),
        task6: tokio::spawn(async move { wait_for_shutdown_watch(&mut srx6).await }),
    };
    let trigger_state2 = Arc::clone(&state2);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        trigger_state2.trigger_shutdown();
    });
    let abnormal2 = serve_and_shutdown(listener2, app2, state2, bg2).await;
    assert!(abnormal2, "最終盤面保存の失敗は非ゼロ終了として報告されるべきです");
}

#[tokio::test]
async fn drive_server_marks_abnormal_when_http_drain_times_out() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config_with_origins(vec![]),
        pool,
        board,
        params,
        1,
    ));
    let mut rx_wait = state.subscribe_shutdown();
    let mut rx1 = state.subscribe_shutdown();
    let mut rx2 = state.subscribe_shutdown();
    let mut rx3 = state.subscribe_shutdown();
    let mut rx4 = state.subscribe_shutdown();
    let mut rx5 = state.subscribe_shutdown();
    let mut rx6 = state.subscribe_shutdown();
    let mut t1 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx1).await });
    let mut t2 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx2).await });
    let mut t3 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx3).await });
    let mut t4 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx4).await });
    let mut t5 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx5).await });
    let mut t6 = tokio::spawn(async move { wait_for_shutdown_watch(&mut rx6).await });

    state.trigger_shutdown();
    let exit = super::lifecycle::drive_server_with_bg_tasks(
        std::future::pending::<std::io::Result<()>>(),
        &state,
        &mut rx_wait,
        &mut t1,
        &mut t2,
        &mut t3,
        &mut t4,
        &mut t5,
        &mut t6,
        Duration::from_millis(30),
    )
    .await;
    assert!(
        exit.abnormal_bg_exit,
        "HTTP 接続完了待機がタイムアウトした場合は abnormal_bg_exit=true として異常終了報告すべきです"
    );
    if !exit.task1_done { let _ = t1.await; }
    if !exit.task2_done { let _ = t2.await; }
    if !exit.task3_done { let _ = t3.await; }
    if !exit.task4_done { let _ = t4.await; }
    if !exit.task5_done { let _ = t5.await; }
    if !exit.task6_done { let _ = t6.await; }
}

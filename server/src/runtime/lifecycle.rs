use super::tasks::BackgroundTasks;
use crate::db;
use crate::state::AppState;
use axum::Router;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tracing::{error, info, warn};

/// シャットダウン待機中のバックグラウンドタスク終了結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskWaitOutcome {
    Clean,
    TimedOutAborted,
    Failed,
}

/// シャットダウン待機中のタスク結果・バックアップ待機結果から異常終了とすべきか集約する
pub(super) fn should_report_shutdown_abnormal(
    abnormal_bg_exit: bool,
    task_outcomes: &[TaskWaitOutcome],
    task6_failed: bool,
    backup_wait_timed_out: bool,
) -> bool {
    abnormal_bg_exit
        || task_outcomes.iter().any(|&o| o != TaskWaitOutcome::Clean)
        || task6_failed
        || backup_wait_timed_out
}

/// WAL TRUNCATE チェックポイントが busy なしで全フレーム統合完了したか判定する
pub(super) fn is_wal_checkpoint_complete(busy: i64, log: i64, checkpointed: i64) -> bool {
    busy == 0 && checkpointed >= log
}

/// HTTP 待受からグレースフルシャットダウン、ダーティチャンク・WAL・DBプール終了処理までを実行し、異常・最終保存失敗時は true を返す
pub async fn serve_and_shutdown(
    listener: tokio::net::TcpListener,
    app: Router,
    state: Arc<AppState>,
    mut bg: BackgroundTasks,
) -> bool {
    let shutdown_state = Arc::clone(&state);
    let mut serve_shutdown_rx = state.subscribe_shutdown();
    let mut shutdown_wait_rx = state.subscribe_shutdown();
    let serve_fut = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = shutdown_signal() => {
                shutdown_state.trigger_shutdown();
            }
            _ = wait_for_shutdown_watch(&mut serve_shutdown_rx) => {}
        }
    });

    // HTTP 待受と並行してバックグラウンドタスクの予期せぬ終了を監視し、シャットダウン通知後は最大 8 秒で切り上げる
    let TaskExit { task1_done, task2_done, task3_done, task4_done, task5_done, task6_done, abnormal_bg_exit } =
        drive_server_with_bg_tasks(
            serve_fut,
            &state,
            &mut shutdown_wait_rx,
            &mut bg.task1,
            &mut bg.task2,
            &mut bg.task3,
            &mut bg.task4,
            &mut bg.task5,
            &mut bg.task6,
            Duration::from_secs(8),
        )
        .await;

    // サーバループ・バックグラウンドタスク異常終了時も含め、全タスク・WebSocket 接続へ停止通知を確実に送る
    state.trigger_shutdown();

    // WebSocket 接続の終了待機と未終了バックグラウンドタスクの完了待機を並列実行する（各最大 8 秒）
    let ws_wait_fut = ws_shutdown_timed_out(&state, Duration::from_secs(8));
    let task1_wait_fut = wait_or_abort_task(
        task1_done,
        &mut bg.task1,
        Duration::from_secs(8),
        "チャンク保存タスク",
    );
    let task2_wait_fut = wait_or_abort_task(
        task2_done,
        &mut bg.task2,
        Duration::from_secs(18),
        "ティック監視タスク",
    );
    let task3_wait_fut = wait_or_abort_task(
        task3_done,
        &mut bg.task3,
        Duration::from_secs(8),
        "定期掃除タスク",
    );
    let task4_wait_fut = wait_or_abort_task(
        task4_done,
        &mut bg.task4,
        Duration::from_secs(5),
        "Web Push ワーカー",
    );
    let task5_wait_fut = wait_or_abort_task(
        task5_done,
        &mut bg.task5,
        Duration::from_secs(5),
        "同接人数配信タスク",
    );
    // VACUUM の中断処理は破棄せず、task2 (18秒) より長い最大20秒待つ。
    // task6 の終了結果は後続の db_backup_lock 待機タイムアウトで失われないよう別フラグで保持する。
    let task6_failed = std::sync::atomic::AtomicBool::new(false);
    let backup_wait = async {
        if !task6_done {
            if let Err(e) = (&mut bg.task6).await {
                task6_failed.store(true, Ordering::Release);
                error!("定期バックアップタスク終了エラー: {}", e);
            }
        }
        state.db_backup_lock.lock().await
    };
    let (ws_timed_out, t1_outcome, t2_outcome, t3_outcome, t4_outcome, t5_outcome, backup_guard) = tokio::join!(
        ws_wait_fut,
        task1_wait_fut,
        task2_wait_fut,
        task3_wait_fut,
        task4_wait_fut,
        task5_wait_fut,
        tokio::time::timeout(Duration::from_secs(20), backup_wait)
    );
    let backup_timed_out = backup_guard.is_err();
    if backup_timed_out {
        warn!("バックアップ終了待機がタイムアウトしたため、未保存データの保存へ進みます");
    }
    let mut shutdown_abnormal = ws_timed_out
        || should_report_shutdown_abnormal(
            abnormal_bg_exit,
            &[t1_outcome, t2_outcome, t3_outcome, t4_outcome, t5_outcome],
            task6_failed.load(Ordering::Acquire),
            backup_timed_out,
        );
    let task2_aborted = t2_outcome == TaskWaitOutcome::TimedOutAborted;

    // 終了前に未保存のダーティチャンクをタイムアウト付きで SQLite へフラッシュする
    // ただし task2 が強制中断された場合はコミット済みティックの上書き巻き戻りレースを避けるため抑止する
    if task2_aborted {
        shutdown_abnormal = true;
        warn!("ティック監視タスクが強制中断されたため、データ巻き戻り防止のためシャットダウン時ダーティチャンク保存を抑止しました");
    } else {
        match tokio::time::timeout(Duration::from_secs(6), state.flush_dirty_chunks()).await {
            Ok(Ok(n)) => info!("シャットダウン時のダーティチャンク保存完了: {} チャンク", n),
            Ok(Err(e)) => {
                shutdown_abnormal = true;
                error!("シャットダウン時のダーティチャンク保存エラー: {}", e);
            }
            Err(_) => {
                shutdown_abnormal = true;
                error!("シャットダウン時のダーティチャンク保存がタイムアウトしました（6秒）");
            }
        }
    }
    match tokio::time::timeout(
        Duration::from_secs(3),
        state.flush_pending_last_disconnected(),
    )
    .await
    {
        Ok(Ok(n)) if n > 0 => info!("シャットダウン時の最終切断時刻保存完了: {} 件", n),
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            shutdown_abnormal = true;
            error!("シャットダウン時の最終切断時刻保存エラー: {}", e);
        }
        Err(_) => {
            shutdown_abnormal = true;
            error!("シャットダウン時の最終切断時刻保存がタイムアウトしました（3秒）");
        }
    }
    match tokio::time::timeout(
        Duration::from_secs(3),
        state.flush_pending_client_meta(),
    )
    .await
    {
        Ok(Ok(n)) if n > 0 => info!("シャットダウン時のクライアント接続情報保存完了: {} 件", n),
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            shutdown_abnormal = true;
            error!("シャットダウン時のクライアント接続情報保存エラー: {}", e);
        }
        Err(_) => {
            shutdown_abnormal = true;
            error!("シャットダウン時のクライアント接続情報保存がタイムアウトしました（3秒）");
        }
    }

    match tokio::time::timeout(Duration::from_secs(3), state.flush_access_stats()).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            shutdown_abnormal = true;
            error!("シャットダウン時のアクセス統計保存エラー: {}", e);
        }
        Err(_) => {
            shutdown_abnormal = true;
            error!("シャットダウン時のアクセス統計保存がタイムアウトしました（3秒）");
        }
    }

    // WAL ファイルをトランケートしてメイン DB ファイルへ統合する
    match tokio::time::timeout(
        Duration::from_secs(10),
        db::checkpoint_wal_truncate(&state.pool),
    )
    .await
    {
        Ok(Ok((busy, log, checkpointed))) if is_wal_checkpoint_complete(busy, log, checkpointed) => {
            info!(
                "シャットダウン時の WAL チェックポイント完了 (busy={}, log={}, checkpointed={})",
                busy, log, checkpointed
            );
        }
        Ok(Ok((busy, log, checkpointed))) => {
            shutdown_abnormal = true;
            warn!(
                "シャットダウン時の WAL チェックポイントが未完了です (busy={}, log={}, checkpointed={})",
                busy, log, checkpointed
            );
        }
        Ok(Err(e)) => {
            shutdown_abnormal = true;
            warn!("シャットダウン時の WAL チェックポイントに失敗しました: {}", e);
        }
        Err(_) => {
            shutdown_abnormal = true;
            warn!("シャットダウン時の WAL チェックポイントがタイムアウトしました（10秒）");
        }
    }

    // SQLite 接続プールをタイムアウト付きでクリーンにクローズする
    if tokio::time::timeout(Duration::from_secs(5), state.pool.close())
        .await
        .is_err()
    {
        shutdown_abnormal = true;
        warn!("SQLite 接続プールのクローズ待機がタイムアウトしました（5秒）");
    }

    shutdown_abnormal
}

async fn wait_or_abort_task(
    already_done: bool,
    handle: &mut tokio::task::JoinHandle<()>,
    timeout: Duration,
    label: &str,
) -> TaskWaitOutcome {
    if already_done {
        return TaskWaitOutcome::Clean;
    }
    match tokio::time::timeout(timeout, &mut *handle).await {
        Ok(Err(e)) => {
            error!("{}終了エラー: {}", label, e);
            TaskWaitOutcome::Failed
        }
        Err(_) => {
            error!(
                "{}の終了待機がタイムアウトしました（{}秒）。タスクを中断します",
                label,
                timeout.as_secs()
            );
            handle.abort();
            let _ = tokio::time::timeout(Duration::from_secs(1), handle).await;
            TaskWaitOutcome::TimedOutAborted
        }
        Ok(Ok(())) => TaskWaitOutcome::Clean,
    }
}

/// シャットダウン通知 watch チャネルが true になる（または送信側が閉じる）まで待機する
pub(super) async fn wait_for_shutdown_watch(rx: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            break;
        }
        if rx.changed().await.is_err() {
            break;
        }
    }
}

pub(super) struct TaskExit {
    pub(super) task1_done: bool,
    pub(super) task2_done: bool,
    pub(super) task3_done: bool,
    pub(super) task4_done: bool,
    pub(super) task5_done: bool,
    pub(super) task6_done: bool,
    pub(super) abnormal_bg_exit: bool,
}

/// HTTP 待受とバックグラウンドタスク群を並列監視し、BG タスク異常終了時は停止通知を出しつつ HTTP 完了またはタイムアウトまで待機する
#[allow(clippy::too_many_arguments)]
pub(super) async fn drive_server_with_bg_tasks<F>(
    serve_fut: F,
    state: &Arc<AppState>,
    shutdown_wait_rx: &mut tokio::sync::watch::Receiver<bool>,
    task1_handle: &mut tokio::task::JoinHandle<()>,
    task2_handle: &mut tokio::task::JoinHandle<()>,
    task3_handle: &mut tokio::task::JoinHandle<()>,
    task4_handle: &mut tokio::task::JoinHandle<()>,
    task5_handle: &mut tokio::task::JoinHandle<()>,
    task6_handle: &mut tokio::task::JoinHandle<()>,
    shutdown_grace_timeout: Duration,
) -> TaskExit
where
    F: std::future::IntoFuture<Output = std::io::Result<()>>,
{
    let serve_fut = serve_fut.into_future();
    tokio::pin!(serve_fut);
    let shutdown_timeout_fut = async {
        wait_for_shutdown_watch(shutdown_wait_rx).await;
        tokio::time::sleep(shutdown_grace_timeout).await;
    };
    tokio::pin!(shutdown_timeout_fut);

    let mut task1_done = false;
    let mut task2_done = false;
    let mut task3_done = false;
    let mut task4_done = false;
    let mut task5_done = false;
    let mut task6_done = false;
    let mut abnormal_bg_exit = false;

    loop {
        tokio::select! {
            res = &mut serve_fut => {
                if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("サーバー実行中にエラーが発生しました: {}", e);
                }
                break;
            }
            res = &mut *task1_handle, if !task1_done => {
                task1_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("チャンク保存バックグラウンドタスクが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中にチャンク保存バックグラウンドタスクが異常終了しました: {}", e);
                }
            }
            res = &mut *task2_handle, if !task2_done => {
                task2_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("ティック監視バックグラウンドタスクが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中にティック監視バックグラウンドタスクが異常終了しました: {}", e);
                }
            }
            res = &mut *task3_handle, if !task3_done => {
                task3_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("定期掃除バックグラウンドタスクが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中に定期掃除バックグラウンドタスクが異常終了しました: {}", e);
                }
            }
            res = &mut *task4_handle, if !task4_done => {
                task4_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("Web Push バックグラウンドワーカーが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中に Web Push バックグラウンドワーカーが異常終了しました: {}", e);
                }
            }
            res = &mut *task5_handle, if !task5_done => {
                task5_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("同接人数配信バックグラウンドタスクが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中に同接人数配信バックグラウンドタスクが異常終了しました: {}", e);
                }
            }
            res = &mut *task6_handle, if !task6_done => {
                task6_done = true;
                if !state.is_shutting_down() {
                    state.mark_bg_task_failed();
                    abnormal_bg_exit = true;
                    error!("定期バックアップバックグラウンドタスクが予期せず終了しました: {:?}", res);
                    state.trigger_shutdown();
                } else if let Err(e) = res {
                    abnormal_bg_exit = true;
                    error!("シャットダウン中に定期バックアップバックグラウンドタスクが異常終了しました: {}", e);
                }
            }
            _ = &mut shutdown_timeout_fut => {
                abnormal_bg_exit = true;
                warn!("シャットダウン時の HTTP 接続完了待機がタイムアウトしました（8秒）。後続の終了処理へ移行します");
                break;
            }
        }
    }

    TaskExit {
        task1_done,
        task2_done,
        task3_done,
        task4_done,
        task5_done,
        task6_done,
        abnormal_bg_exit,
    }
}

/// Ctrl+C / SIGTERM (Unix) / Ctrl+Break・Close・Shutdown (Windows) を待機するグレースフルシャットダウン用シグナル
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = async {
            tokio::signal::ctrl_c()
                .await
                .expect("Ctrl+C シグナルハンドラの登録に失敗しました");
        };
        let terminate = async {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("SIGTERM シグナルハンドラの登録に失敗しました")
                .recv()
                .await;
        };
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    }

    #[cfg(windows)]
    {
        async fn wait_optional_win_signal(name: &str, res: std::io::Result<impl FutureRecv>) {
            match res {
                Ok(mut sig) => {
                    sig.recv_signal().await;
                }
                Err(e) => {
                    warn!("Windows シグナルハンドラ({})の登録に失敗しました: {}", name, e);
                    std::future::pending::<()>().await;
                }
            }
        }
        trait FutureRecv {
            async fn recv_signal(&mut self);
        }
        impl FutureRecv for tokio::signal::windows::CtrlBreak {
            async fn recv_signal(&mut self) {
                let _ = self.recv().await;
            }
        }
        impl FutureRecv for tokio::signal::windows::CtrlClose {
            async fn recv_signal(&mut self) {
                let _ = self.recv().await;
            }
        }
        impl FutureRecv for tokio::signal::windows::CtrlShutdown {
            async fn recv_signal(&mut self) {
                let _ = self.recv().await;
            }
        }

        let ctrl_c = async {
            match tokio::signal::ctrl_c().await {
                Ok(()) => {}
                Err(e) => {
                    warn!("Windows Ctrl+C シグナルハンドラの登録に失敗しました: {}", e);
                    std::future::pending::<()>().await;
                }
            }
        };
        let ctrl_break = wait_optional_win_signal("ctrl_break", tokio::signal::windows::ctrl_break());
        let ctrl_close = wait_optional_win_signal("ctrl_close", tokio::signal::windows::ctrl_close());
        let ctrl_shutdown =
            wait_optional_win_signal("ctrl_shutdown", tokio::signal::windows::ctrl_shutdown());

        tokio::select! {
            _ = ctrl_c => {},
            _ = ctrl_break => {},
            _ = ctrl_close => {},
            _ = ctrl_shutdown => {},
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        tokio::signal::ctrl_c()
            .await
            .expect("Ctrl+C シグナルハンドラの登録に失敗しました");
    }

    info!("シャットダウンシグナルを受信しました。終了処理を開始します...");
}

pub(crate) async fn ws_shutdown_timed_out(state: &AppState, limit: Duration) -> bool {
    let ws_wait_deadline = tokio::time::Instant::now() + limit;
    while state.ws_total_slots.load(Ordering::Acquire) > 0
        || state.ws_finalizing.load(Ordering::Acquire) > 0
    {
        if tokio::time::Instant::now() >= ws_wait_deadline {
            warn!(
                "WebSocket 接続の終了待機がタイムアウトしました（残存: {} 件、履歴確定中: {} 件）",
                state.ws_total_slots.load(Ordering::Acquire),
                state.ws_finalizing.load(Ordering::Acquire)
            );
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

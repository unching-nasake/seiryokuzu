//! SQLite オンラインバックアップ実行・中断制御・ステージング/一時ファイル掃除。

use super::identity::*;
use super::list_rotate::*;
use super::lock::*;
use super::protected_state::*;
use super::*;
use chrono::Utc;
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::path::Path;
use tokio::sync::watch;

extern "C" {
    fn sqlite3_interrupt(db: *mut std::ffi::c_void);
}

// SQLite ワーカーが実行を始める前の interrupt は無効なので、終了確認まで繰り返す。
pub(super) async fn interrupt_until_finished(
    mut query: impl std::future::Future + Unpin,
    interrupt: impl Fn(),
) {
    loop {
        interrupt();
        if tokio::time::timeout(std::time::Duration::from_millis(100), &mut query).await.is_ok() {
            break;
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
pub(super) async fn interrupt_retries_until_worker_finishes() {
    let calls = std::cell::Cell::new(0);
    let mut query = Box::pin(tokio::time::sleep(std::time::Duration::from_millis(250)));
    interrupt_until_finished(&mut query, || calls.set(calls.get() + 1)).await;
    assert_eq!(calls.get(), 3);
    assert!(query.is_elapsed());
}

#[cfg(test)]
#[tokio::test]
pub(super) async fn vacuum_interrupt_before_start_is_retried_on_running_sqlite_worker() {
    use std::time::Duration;
    let mut conn = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    sqlx::query("CREATE TABLE probe AS WITH RECURSIVE n(x) AS (
        SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<1000
    ) SELECT x FROM n").execute(&mut conn).await.unwrap();

    // ワーカーが VACUUM を開始したところで待機させ、最初の中断だけが空振りするようにする。
    let (release, wait) = std::sync::mpsc::channel();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let raw = {
        let mut handle = conn.lock_handle().await.unwrap();
        let mut started = false;
        handle.set_progress_handler(100, move || {
            if !started {
                started = true;
                let _ = started_tx.send(());
                let _ = wait.recv_timeout(Duration::from_secs(5));
            }
            true
        });
        handle.as_raw_handle().as_ptr() as usize
    };
    let mut result = None;
    let vacuum = Box::pin(async {
        result = Some(sqlx::query("VACUUM INTO ':memory:'").execute(&mut conn).await);
    });
    let calls = std::cell::Cell::new(0);
    interrupt_until_finished(vacuum, || {
        let running = started_rx.try_recv().is_ok();
        // conn はクエリ終了まで専有する。
        unsafe { sqlite3_interrupt(raw as *mut std::ffi::c_void) };
        calls.set(calls.get() + 1);
        if running {
            let _ = release.send(());
        }
    }).await;
    assert!(calls.get() >= 2);
    let error = result.unwrap().unwrap_err();
    assert_eq!(error.as_database_error().unwrap().code().as_deref(), Some("9"));
    conn.close().await.unwrap();
}

/// バックアップ中断（Future キャンセル含む）時に書きかけの一時ファイルを自動削除する RAII ガード
pub(in crate::db) struct TempBackupFileGuard(pub(in crate::db) Option<std::path::PathBuf>);

impl TempBackupFileGuard {
    pub(in crate::db) fn defuse(&mut self) {
        self.0 = None;
    }
}

pub(super) fn remove_temp_backup_file_with_retry(path: &Path) {
    // Windows では中断直後の VACUUM INTO がハンドルを閉じるまで一時的に共有違反になるため短時間リトライする
    for attempt in 0..4 {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) if attempt < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let _ = e;
            }
            Err(e) => {
                tracing::warn!(
                    "一時バックアップファイルの削除に失敗しました ({}): {}",
                    path.display(),
                    e
                );
                return;
            }
        }
    }
}

impl Drop for TempBackupFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || remove_temp_backup_file_with_retry(&path));
            } else {
                remove_temp_backup_file_with_retry(&path);
            }
        }
    }
}

/// 起動時に前回クラッシュ・強制停止等で残存した当該 DB 専用のバックアップ一時ファイルを掃除する
/// （HTTP 受付・定期バックアップ開始前に実行されるため、コンテナ再起動時の同一 PID 残骸も含めて削除する）
pub fn cleanup_stale_backup_temps_on_startup_for_owner(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
) {
    if !is_valid_backup_owner_id(owner_id) {
        return;
    }
    if let Err(e) = validate_backup_dir_for_db(backup_dir, db_path) {
        tracing::error!("起動時バックアップ一時ファイル掃除を中断しました: {}", e);
        return;
    }
    // デプロイID側も競合中なら待たずにスキップし、先行プロセスの作業を妨げない
    let ns_tag = match try_resolve_backup_namespace_tag(owner_id, db_path, explicit_deploy_id) {
        Ok(Some(tag)) => tag,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(
                "環境識別子が確認できないため起動時バックアップ一時ファイル掃除をスキップします: {}",
                e
            );
            return;
        }
    };
    // 作成中の先行プロセスの一時ファイルを誤削除しないよう、同じ名前空間ロックをノンブロッキング取得できた場合のみ掃除する
    let _ns_lock = match try_acquire_namespace_backup_lock(backup_dir, &ns_tag) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            tracing::info!(
                "他プロセスがバックアップ排他ロックを保持中または保存先未作成のため、起動時一時ファイル掃除をスキップします"
            );
            return;
        }
        Err(e) => {
            tracing::warn!(
                "バックアップ排他ロック確認に失敗したため起動時一時ファイル掃除をスキップします: {}",
                e
            );
            return;
        }
    };
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() && !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !is_exact_backup_temp_name(&name_str, &ns_tag, ft.is_dir()) {
            continue;
        }
        let path = entry.path();
        if paths_refer_to_same_file(&path, db_path) {
            tracing::error!(
                "稼働中 DB 本体と一致するパス ({}) の削除を拒否しました",
                path.display()
            );
            continue;
        }
        if ft.is_dir() { cleanup_known_backup_staging_dir(&path, false); } else { let _ = std::fs::remove_file(path); }
    }
}

/// 1時間以上前に残存した当該 DB 専用の古いバックアップ一時ファイルを掃除する
pub(super) fn cleanup_stale_backup_temps_for_db(backup_dir: &Path, db_path: &Path, owner_tag: &str) {
    let Ok(entries) = std::fs::read_dir(backup_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() && !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !is_exact_backup_temp_name(&name_str, owner_tag, ft.is_dir()) {
            continue;
        }
        let path = entry.path();
        if paths_refer_to_same_file(&path, db_path) {
            tracing::error!(
                "稼働中 DB 本体と一致するパス ({}) の削除を拒否しました",
                path.display()
            );
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(3600));
        if is_stale {
            if ft.is_dir() { cleanup_known_backup_staging_dir(&path, false); } else { let _ = std::fs::remove_file(path); }
        }
    }
}

/// WAL 稼働中でも安全に静止スナップショットを作成するオンラインバックアップ関数（一時ファイル＋quick_check＋原子的リネーム、既存上書き禁止）
#[cfg(test)]
pub async fn backup_database(pool: &SqlitePool, dest_path: &Path) -> Result<(), String> {
    backup_database_with_shutdown(pool, dest_path, None).await
}

/// シャットダウン通知監視付きのオンライン DB バックアップ関数（公開前失敗と公開後失敗を型で区別）
pub(super) async fn backup_database_with_shutdown_classified(
    pool: &SqlitePool,
    dest_path: &Path,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<(), BackupCreateError> {
    let (_stage_guard, mut tmp_guard, tmp_path) = async {
        if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
            return Err("サーバーシャットダウン中のためバックアップを中断しました".to_string());
        }
    let dest = dest_path.to_path_buf();
    let stage_dir = tokio::task::spawn_blocking(move || -> Result<std::path::PathBuf, String> {
        if dest.exists() {
            return Err(format!(
                "バックアップ先ファイルが既に存在します: {}",
                dest.display()
            ));
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(p) = parent {
            let _ = ensure_durable_private_dir(p)
                .map_err(|e| format!("バックアップ先ディレクトリ作成失敗: {}", e))?;
        }
        let fname = dest
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "バックアップ先ファイル名が不正です".to_string())?;
        let nanos = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        let tmp_name = format!(".{}.tmp.{}.{}.d", fname, std::process::id(), nanos);
        let dir = parent.unwrap_or(Path::new(".")).join(tmp_name);
        create_private_staging_dir(&dir).map_err(|e| format!("一時ディレクトリ作成失敗: {e}"))?;
        Ok(dir)
    })
    .await
    .map_err(|e| format!("バックアップ準備タスク失敗: {}", e))??;

    let tmp_path = stage_dir.join("snapshot.db");
    let stage_guard = TempBackupStageDirGuard(Some(stage_dir));
    let tmp_guard = TempBackupFileGuard(Some(tmp_path.clone()));
    let tmp_str = tmp_path
        .to_str()
        .ok_or_else(|| "バックアップ一時パスが有効な UTF-8 ではありません".to_string())?
        .to_string();

    // シャットダウン通知を並行監視し、停止時は sqlite3_interrupt で VACUUM INTO を確実に中断してから終了を待つ
    let mut vacuum_rx = shutdown_rx.cloned();
    let options = pool.connect_options();
    if options.get_filename() == Path::new(":memory:") {
        return Err("インメモリ DB は専用接続でバックアップできません".into());
    }
    let mut vacuum_conn = SqliteConnection::connect_with(&options)
        .await
        .map_err(|e| format!("オンラインバックアップ用DB接続取得失敗: {}", e))?;
    let raw_db_ptr = {
        let mut handle = vacuum_conn
            .lock_handle()
            .await
            .map_err(|e| format!("オンラインバックアップ用SQLiteハンドル取得失敗: {}", e))?;
        handle.as_raw_handle().as_ptr() as usize
    };
    let mut vacuum_fut = Box::pin(
        sqlx::query("VACUUM INTO ?")
            .bind(&tmp_str)
            .execute(&mut vacuum_conn),
    );
    // watch::Sender が false のまま drop されただけではシャットダウン扱いせず、true を受け取った時のみ完了する
    async fn wait_for_shutdown_signal(rx: &mut tokio::sync::watch::Receiver<bool>) {
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
        std::future::pending::<()>().await;
    }

    // 呼び出し側で専用接続を保持し、クエリ終了を待ってから接続を閉じる。
    async fn run_interruptible<F: std::future::Future + Unpin>(
        mut query: F,
        rx: Option<&mut watch::Receiver<bool>>,
        raw_db_ptr: usize,
    ) -> Option<F::Output> {
        let Some(rx) = rx else { return Some(query.await) };
        tokio::select! {
            res = &mut query => Some(res),
            _ = wait_for_shutdown_signal(rx) => {
                interrupt_until_finished(&mut query, || {
                    // 専用接続のハンドルはクエリ終了後に close するまで有効。
                    unsafe { sqlite3_interrupt(raw_db_ptr as *mut std::ffi::c_void) };
                }).await;
                None
            }
        }
    }
    let vacuum_res = run_interruptible(&mut vacuum_fut, vacuum_rx.as_mut(), raw_db_ptr).await;
    drop(vacuum_fut);
    vacuum_conn.close().await.map_err(|e| format!("バックアップ接続終了失敗: {e}"))?;
    match vacuum_res {
        None => {
            tracing::warn!("シャットダウン通知により実行中の VACUUM INTO バックアップを中断しました");
            return Err("サーバーシャットダウン中のためバックアップを中断しました".to_string());
        }
        Some(Err(e)) => {
            return Err(format!("オンラインバックアップ作成失敗: {}", e));
        }
        Some(Ok(_)) => {}
    }
    if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
        return Err("サーバーシャットダウン中のためバックアップを中断しました".to_string());
    }

    // 確定リネーム前に一時バックアップの SQLite 整合性検証（quick_check）を実施する
    let verify_opts = SqliteConnectOptions::new()
        .filename(&tmp_path)
        .read_only(true);
    let mut conn = SqliteConnection::connect_with(&verify_opts)
        .await
        .map_err(|e| format!("バックアップ整合性確認接続失敗: {e}"))?;
    let check_result = async {
        let ptr = conn.lock_handle().await
            .map_err(|e| format!("整合性確認用SQLiteハンドル取得失敗: {e}"))?
            .as_raw_handle().as_ptr() as usize;
        let query = sqlx::query_scalar::<_, String>("PRAGMA quick_check").fetch_one(&mut conn);
        run_interruptible(Box::pin(query), vacuum_rx.as_mut(), ptr).await
            .ok_or_else(|| "シャットダウンのためバックアップ整合性確認を中断しました".to_string())?
            .map_err(|e| format!("バックアップ quick_check 失敗: {e}"))
    }.await;
    conn.close().await.map_err(|e| format!("整合性確認接続終了失敗: {e}"))?;
    let result = check_result?;
    if !result.eq_ignore_ascii_case("ok") {
        return Err(format!("バックアップ整合性チェック異常: {result}"));
    }
    if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
        return Err("サーバーシャットダウン中のためバックアップ確定を中断しました".to_string());
    }
    Ok((stage_guard, tmp_guard, tmp_path))
    }
    .await
    .map_err(BackupCreateError::PrePublish)?;

    let final_dest = dest_path.to_path_buf();
    let tmp_for_rename = tmp_path.clone();
    tokio::task::spawn_blocking(move || -> Result<(), BackupCreateError> {
        if final_dest.exists() {
            return Err(BackupCreateError::PrePublish(format!(
                "バックアップ先ファイルが既に存在します: {}",
                final_dest.display()
            )));
        }
        // リネーム公開前にコピーファイル本体をディスクへ永続化する
        super::restrict_file_permissions_0600_strict(&tmp_for_rename).map_err(BackupCreateError::PrePublish)?;
        #[cfg(test)]
        if take_injected_pre_publish_snapshot_sync_failure(final_dest.parent(), &tmp_for_rename) {
            return Err(BackupCreateError::PrePublish(format!(
                "テスト注入による公開前バックアップ本体ファイル同期失敗 ({})",
                tmp_for_rename.display()
            )));
        }
        sync_file_path(&tmp_for_rename).map_err(BackupCreateError::PrePublish)?;
        // 既存ファイルの上書きなしで耐久性付き公開リネーム＋同期を行う（公開前/公開後を型で区別）
        durable_rename_classified(&tmp_for_rename, &final_dest, false)?;
        Ok(())
    })
    .await
    .map_err(|e| BackupCreateError::PrePublish(format!("バックアップ確定タスク失敗: {}", e)))??;

    tmp_guard.defuse();
    Ok(())
}

/// シャットダウン監視付きで SQLite のオンラインバックアップを作成する（後方互換の文字列エラーラッパー）
#[cfg(test)]
pub async fn backup_database_with_shutdown(
    pool: &SqlitePool,
    dest_path: &Path,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<(), String> {
    backup_database_with_shutdown_classified(pool, dest_path, shutdown_rx)
        .await
        .map_err(BackupCreateError::into_message)
}

/// タイムスタンプ付きオンラインバックアップを作成し、古い世代をローテーション削除する
#[cfg(test)]
pub async fn create_timestamped_backup(
    pool: &SqlitePool,
    backup_dir: &Path,
    keep_count: usize,
) -> Result<BackupCreateOutcome, String> {
    create_timestamped_backup_with_shutdown(pool, backup_dir, keep_count, None, None).await
}

/// テスト用: 明示デプロイ識別子を指定してタイムスタンプ付きオンラインバックアップを作成する
#[cfg(test)]
pub async fn create_timestamped_backup_with_deploy_id(
    pool: &SqlitePool,
    backup_dir: &Path,
    keep_count: usize,
    explicit_deploy_id: Option<&str>,
) -> Result<BackupCreateOutcome, String> {
    create_timestamped_backup_with_shutdown(pool, backup_dir, keep_count, explicit_deploy_id, None)
        .await
}

/// シャットダウン通知監視付きのタイムスタンプ付きオンラインバックアップを作成する（公開前失敗と公開後失敗を型で区別）
pub async fn create_timestamped_backup_with_shutdown_classified(
    pool: &SqlitePool,
    backup_dir: &Path,
    keep_count: usize,
    explicit_deploy_id: Option<&str>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<BackupCreateOutcome, BackupCreateError> {
    if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
        return Err(BackupCreateError::PrePublish(
            "サーバーシャットダウン中のためバックアップを中断しました".to_string(),
        ));
    }
    let db_path = pool.connect_options().get_filename().to_path_buf();
    validate_backup_dir_for_db(backup_dir, &db_path).map_err(BackupCreateError::PrePublish)?;
    let owner_id = ensure_backup_owner_id(pool)
        .await
        .map_err(BackupCreateError::PrePublish)?;
    let explicit_owned = explicit_deploy_id.map(str::to_string);
    let db_for_deploy = db_path.clone();
    let explicit_for_deploy = explicit_owned.clone();
    let shutdown_for_deploy = shutdown_rx.cloned();
    let deploy_id = tokio::task::spawn_blocking(move || {
        ensure_deploy_id_with_shutdown(
            &db_for_deploy,
            explicit_for_deploy.as_deref(),
            shutdown_for_deploy.as_ref(),
        )
    })
    .await
    .map_err(|e| BackupCreateError::PrePublish(format!("デプロイ識別子確保タスク失敗: {e}")))?
    .map_err(BackupCreateError::PrePublish)?;
    let ns_tag = backup_namespace_tag_for_deploy(&owner_id, &deploy_id, &db_path);

    let dir_for_prep = backup_dir.to_path_buf();
    let db_for_prep = db_path.clone();
    let tag_for_prep = ns_tag.clone();
    let shutdown_for_prep = shutdown_rx.cloned();
    // 同じ名前空間を使う複数プロセス間で、未確定記録〜コピー公開〜保護名確定〜世代整理を一体で直列化する
    let (ns_lock, filename, dest_path, post_publish_pending_state) =
        tokio::task::spawn_blocking(
            move || -> Result<(NamespaceBackupLockGuard, String, std::path::PathBuf, BackupProtectedState), String> {
                let ns_lock = acquire_namespace_backup_lock_with_shutdown(
                    &dir_for_prep,
                    &tag_for_prep,
                    DEFAULT_BACKUP_LOCK_TIMEOUT,
                    shutdown_for_prep.as_ref(),
                )?;
                if is_shutdown_requested(shutdown_for_prep.as_ref()) {
                    return Err("サーバーシャットダウン中のためバックアップを中断しました".to_string());
                }
                cleanup_stale_backup_temps_for_db(&dir_for_prep, &db_for_prep, &tag_for_prep);

                let ts = Utc::now().format("%Y%m%d_%H%M%S_%3f").to_string();
                let mut filename = format!("seiryokuzu_backup_{}_{}.db", tag_for_prep, ts);
                let mut dest_path = dir_for_prep.join(&filename);
                if dest_path.exists() {
                    let mut found = false;
                    for seq in 1..=99usize {
                        let candidate =
                            format!("seiryokuzu_backup_{}_{}_{:02}.db", tag_for_prep, ts, seq);
                        let candidate_path = dir_for_prep.join(&candidate);
                        if !candidate_path.exists() {
                            filename = candidate;
                            dest_path = candidate_path;
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        return Err("バックアップファイル名の生成が競合しました".to_string());
                    }
                }
                if paths_refer_to_same_file(&dest_path, &db_for_prep) {
                    return Err("バックアップ出力先が稼働中の DB 本体と衝突しています".to_string());
                }
                if is_shutdown_requested(shutdown_for_prep.as_ref()) {
                    return Err("サーバーシャットダウン中のためバックアップを中断しました".to_string());
                }
                // 直前に確定確認できていた成功名・時刻および既知の未確定件数を引き継いだまま未確定 (pending) へ切り替える
                let (last_confirmed_filename, last_confirmed_unix, prev_unconfirmed_count) =
                    match read_backup_protected_state_for_tag(&dir_for_prep, &tag_for_prep) {
                        Ok(Some(prev)) => {
                            let (f, u) = prev.last_confirmed();
                            (f, u, prev.unconfirmed_count())
                        }
                        _ => (None, None, 0),
                    };
                let pre_publish_pending = BackupProtectedState::Pending {
                    pending_filename: filename.clone(),
                    last_confirmed_filename: last_confirmed_filename.clone(),
                    last_confirmed_unix,
                    unconfirmed_count: prev_unconfirmed_count,
                };
                write_backup_protected_state(&dir_for_prep, &tag_for_prep, &pre_publish_pending, None)?;
                let post_publish_pending = BackupProtectedState::Pending {
                    pending_filename: filename.clone(),
                    last_confirmed_filename,
                    last_confirmed_unix,
                    unconfirmed_count: prev_unconfirmed_count.saturating_add(1),
                };
                Ok((ns_lock, filename, dest_path, post_publish_pending))
            },
        )
        .await
        .map_err(|e| BackupCreateError::PrePublish(format!("バックアップファイル名準備タスク失敗: {}", e)))?
        .map_err(BackupCreateError::PrePublish)?;

    if let Err(err) = backup_database_with_shutdown_classified(pool, &dest_path, shutdown_rx).await {
        if matches!(err, BackupCreateError::PostPublish(_)) {
            let dir_bump = backup_dir.to_path_buf();
            let tag_bump = ns_tag.clone();
            let pending_bump = post_publish_pending_state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ns_lock = ns_lock;
                let _ = write_backup_protected_state(&dir_bump, &tag_bump, &pending_bump, None);
            })
            .await;
        }
        return Err(err);
    }

    let dir_for_post = backup_dir.to_path_buf();
    let db_for_post = db_path;
    let tag_for_post = ns_tag;
    let dest_for_meta = dest_path.clone();
    let shutdown_for_post = shutdown_rx.cloned();
    let outcome = tokio::task::spawn_blocking(move || -> Result<BackupCreateOutcome, BackupCreateError> {
        let _ns_lock = ns_lock;
        let bump_unconfirmed = || {
            let _ = write_backup_protected_state(
                &dir_for_post,
                &tag_for_post,
                &post_publish_pending_state,
                None,
            );
        };
        if is_shutdown_requested(shutdown_for_post.as_ref()) {
            bump_unconfirmed();
            return Err(BackupCreateError::PostPublish(
                "サーバーシャットダウン中のためバックアップ確定を中断しました".to_string(),
            ));
        }
        #[cfg(test)]
        if take_injected_post_publish_metadata_failure(&dir_for_post) {
            bump_unconfirmed();
            return Err(BackupCreateError::PostPublish(format!(
                "テスト注入によるバックアップファイル属性取得失敗 ({})",
                dest_for_meta.display()
            )));
        }
        let meta = match std::fs::metadata(&dest_for_meta) {
            Ok(m) => m,
            Err(e) => {
                bump_unconfirmed();
                return Err(BackupCreateError::PostPublish(format!(
                    "バックアップファイル属性取得失敗: {}",
                    e
                )));
            }
        };
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or_else(|| Utc::now().timestamp());
        let created = BackupFileInfo {
            filename,
            size_bytes: meta.len(),
            modified_unix,
        };

        // 保存先ディレクトリの永続化を確認できない（Windows でアプリが新規作成した階層・旧版由来の空マーカー等）場合は、
        // コピー作成自体は成功しつつ、確定扱いと旧世代の自動削除を止めて理由と復旧手順を表示する
        match ensure_durable_private_dir_for_db(&dir_for_post, Some(&db_for_post)) {
            Ok(DirDurabilityStatus::Confirmed) => {}
            Ok(DirDurabilityStatus::Unconfirmed { reason }) => {
                bump_unconfirmed();
                return Ok(BackupCreateOutcome {
                    auto_prune_removed_count: 0,
                    backup: created,
                    rotation_warning: Some(reason),
                    partial_reason: Some(BackupPartialReason::ProtectionCommitFailed),
                });
            }
            Err(e) => {
                bump_unconfirmed();
                return Err(BackupCreateError::PostPublish(e));
            }
        }

        // コピー成功後に保護情報を確定する。確定失敗時はコピー成功を維持しつつ整理を中止し、
        // 直前の確定履歴と未確定件数を保った pending_state へ戻して整理のみ再試行を抑止する
        let committed_state = BackupProtectedState::Committed {
            filename: created.filename.clone(),
            confirmed_unix: Some(created.modified_unix),
        };
        let mut auto_prune_removed_count = 0;
        let (rotation_warning, partial_reason) = match write_backup_protected_state(
            &dir_for_post,
            &tag_for_post,
            &committed_state,
            Some(&post_publish_pending_state),
        ) {
                Ok(()) => match rotate_backups_for_tag_unlocked(
                    &dir_for_post,
                    &db_for_post,
                    &tag_for_post,
                    keep_count,
                    Some(&created.filename),
                    shutdown_for_post.as_ref(),
                ) {
                    Ok(removed) => {
                        auto_prune_removed_count = removed;
                        (None, None)
                    }
                    Err(e) => (Some(e), Some(BackupPartialReason::RotationFailed)),
                },
                Err(e) => (
                    Some(format!(
                        "保護情報の確定に失敗したため世代整理を中止しました（新規バックアップを作成してください）: {e}"
                    )),
                    Some(BackupPartialReason::ProtectionCommitFailed),
                ),
            };
        Ok(BackupCreateOutcome {
            backup: created,
            auto_prune_removed_count,
            rotation_warning,
            partial_reason,
        })
    })
    .await
    .map_err(|e| BackupCreateError::PostPublish(format!("バックアップ後処理タスク失敗: {}", e)))??;
    Ok(outcome)
}

/// シャットダウン通知監視付きのタイムスタンプ付きオンラインバックアップを作成する
#[cfg(test)]
pub async fn create_timestamped_backup_with_shutdown(
    pool: &SqlitePool,
    backup_dir: &Path,
    keep_count: usize,
    explicit_deploy_id: Option<&str>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<BackupCreateOutcome, String> {
    create_timestamped_backup_with_shutdown_classified(
        pool,
        backup_dir,
        keep_count,
        explicit_deploy_id,
        shutdown_rx,
    )
    .await
    .map_err(BackupCreateError::into_message)
}

pub(super) const KNOWN_BACKUP_STAGING_FILES: &[&str] = &[
    "snapshot.db",
    "snapshot.db-wal",
    "snapshot.db-shm",
    "snapshot.db-journal",
];

/// バックアップ一時作業ディレクトリ内の既知の一時ファイルのみを削除し、空になった場合のみディレクトリを除去する。
/// 未知のファイルやサブディレクトリが含まれる場合は削除せず警告ログを出して保全する。
pub(super) fn cleanup_known_backup_staging_dir(dir: &Path, retry_on_busy: bool) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!(
                "バックアップ一時作業ディレクトリの読み込みに失敗したため残しました ({}): {}",
                dir.display(),
                e
            );
            return;
        }
    };

    let mut has_unknown = false;
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            has_unknown = true;
            tracing::warn!(
                "バックアップ一時作業ディレクトリ内の項目取得に失敗したためディレクトリを残しました ({})",
                dir.display()
            );
            continue;
        };
        let path = entry.path();
        let is_known_file = entry
            .file_type()
            .ok()
            .is_some_and(|ft| ft.is_file())
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| KNOWN_BACKUP_STAGING_FILES.contains(&n));
        if is_known_file {
            if retry_on_busy {
                remove_temp_backup_file_with_retry(&path);
            } else if let Err(e) = std::fs::remove_file(&path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    has_unknown = true;
                    tracing::warn!(
                        "バックアップ既知一時ファイルの削除に失敗しました ({}): {}",
                        path.display(),
                        e
                    );
                }
            }
        } else {
            has_unknown = true;
            tracing::warn!(
                "バックアップ一時作業ディレクトリ ({}) 内に不明な項目 ({}) が存在するため削除せず残しました",
                dir.display(),
                path.display()
            );
        }
    }

    if has_unknown {
        return;
    }

    let attempts = if retry_on_busy { 4 } else { 1 };
    for attempt in 0..attempts {
        match std::fs::remove_dir(dir) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt + 1 < attempts => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                tracing::warn!(
                    "バックアップ一時作業ディレクトリの削除に失敗しました ({}): {}",
                    dir.display(),
                    e
                );
                return;
            }
        }
    }
}

pub(super) fn remove_temp_backup_dir_with_retry(path: &Path) {
    cleanup_known_backup_staging_dir(path, true);
}

/// 非公開の一時作業ディレクトリを終了・中断時に自動削除する RAII ガード
pub(super) struct TempBackupStageDirGuard(Option<std::path::PathBuf>);

impl Drop for TempBackupStageDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn_blocking(move || remove_temp_backup_dir_with_retry(&path));
            } else {
                remove_temp_backup_dir_with_retry(&path);
            }
        }
    }
}

/// 作成時から所有者専用 (0700) の非公開作業ディレクトリを作成する（親ディレクトリの権限は変更しない）
pub(super) fn create_private_staging_dir(dir: &Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

pub(super) fn is_canonical_positive_u32_decimal(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.starts_with('0') {
        return false;
    }
    s.parse::<u32>().is_ok_and(|v| v > 0)
}

/// 非負 `i64`（`Utc::now().timestamp_nanos_opt().filter(|&n| n >= 0).unwrap_or(0)`）の正規 10 進表記（`0` は許可・先頭余剰ゼロ不可）か検証する
pub(super) fn is_canonical_non_negative_i64_decimal(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if s.len() > 1 && s.starts_with('0') {
        return false;
    }
    s.parse::<i64>().is_ok_and(|v| v >= 0)
}

/// この処理が生成する正確なバックアップ一時命名に一致するか判定する。
/// - ステージングディレクトリ (`expect_dir = true`):  `.seiryokuzu_backup_<scope>_<stamp>.db.tmp.<pid:u32>0.<nanos:i64>=0.d`
/// - 旧形式の一時ファイル (`expect_dir = false`):    `.seiryokuzu_backup_<scope>_<stamp>.db.tmp.<pid:u32>0.<nanos:i64>=0`
pub(super) fn is_exact_backup_temp_name(name: &str, scope: &str, expect_dir: bool) -> bool {
    let Some(without_dot) = name.strip_prefix('.') else {
        return false;
    };
    let rest = if expect_dir {
        let Some(r) = without_dot.strip_suffix(".d") else {
            return false;
        };
        r
    } else {
        without_dot
    };
    let Some((base_fname, tmp_suffix)) = rest.split_once(".tmp.") else {
        return false;
    };
    if !is_owned_backup_filename(base_fname, scope) {
        return false;
    }
    let mut parts = tmp_suffix.split('.');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(pid), Some(nanos), None) => {
            is_canonical_positive_u32_decimal(pid) && is_canonical_non_negative_i64_decimal(nanos)
        }
        _ => false,
    }
}

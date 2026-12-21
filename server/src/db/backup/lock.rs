//! 名前空間単位のバックアップ排他ファイルロックとテスト用競合観測。

use super::*;
use std::path::Path;
use tokio::sync::watch;

#[cfg(test)]
pub(super) struct LockContentionObserver {
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
pub(super) fn lock_contention_observers(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, LockContentionObserver>> {
    static OBSERVERS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, LockContentionObserver>>,
    > = std::sync::OnceLock::new();
    OBSERVERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(test)]
pub(crate) struct LockContentionWatchGuard {
    key: String,
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
impl LockContentionWatchGuard {
    pub(crate) fn register(lock_path: &Path) -> Self {
        let key = normalize_path_for_identity(lock_path);
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        lock_contention_observers().lock().unwrap().insert(
            key.clone(),
            LockContentionObserver {
                count: std::sync::Arc::clone(&count),
                notify: std::sync::Arc::clone(&notify),
            },
        );
        Self { key, count, notify }
    }

    pub(crate) async fn wait_until_waiters(&self, expected: usize) {
        loop {
            let notified = self.notify.notified();
            if self.count.load(std::sync::atomic::Ordering::SeqCst) >= expected {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
impl Drop for LockContentionWatchGuard {
    fn drop(&mut self) {
        lock_contention_observers().lock().unwrap().remove(&self.key);
    }
}

#[cfg(test)]
pub(super) fn notify_lock_contention_once(lock_path: &Path) {
    let key = normalize_path_for_identity(lock_path);
    if let Some(observer) = lock_contention_observers().lock().unwrap().get(&key) {
        observer
            .count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        observer.notify.notify_waiters();
    }
}

pub(super) fn acquire_file_lock_bounded(
    file: &std::fs::File,
    lock_path: &Path,
    timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    #[cfg(test)]
    let mut reported_contention = false;
    loop {
        if is_shutdown_requested(shutdown_rx) {
            return Err("サーバーシャットダウン中のためバックアップ排他ロック取得を中断しました".to_string());
        }
        match file.try_lock() {
            Ok(()) => {
                // ロック取得直後にも停止状態を再確認し、停止要求済みなら即座に解放して中断する
                if is_shutdown_requested(shutdown_rx) {
                    let _ = file.unlock();
                    return Err(
                        "サーバーシャットダウン中のためバックアップ排他ロック取得を中断しました"
                            .to_string(),
                    );
                }
                return Ok(());
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                #[cfg(test)]
                if !reported_contention {
                    reported_contention = true;
                    notify_lock_contention_once(lock_path);
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(format!(
                        "バックアップ排他ロックの取得がタイムアウトしました ({}ms): {}",
                        timeout.as_millis(),
                        lock_path.display()
                    ));
                }
                let sleep_dur = (deadline - now).min(BACKUP_LOCK_POLL_INTERVAL);
                std::thread::sleep(sleep_dur);
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(format!(
                    "バックアップ排他ロックの取得に失敗しました ({}): {e}",
                    lock_path.display()
                ));
            }
        }
    }
}

/// 同じ名前空間を使う複数プロセス間でバックアップ生成と世代整理を直列化する OS ファイルロックガード
pub struct NamespaceBackupLockGuard {
    _file: std::fs::File,
}

/// ノンブロッキングで名前空間排他ロックの取得を試みる（他プロセス保持中や保存先未作成なら `Ok(None)` を即座に返す）
pub(super) fn try_acquire_namespace_backup_lock(
    backup_dir: &Path,
    ns_tag: &str,
) -> Result<Option<NamespaceBackupLockGuard>, String> {
    if !backup_dir.exists() {
        return Ok(None);
    }
    let lock_path = backup_dir.join(format!("{BACKUP_LOCK_PREFIX}{ns_tag}.lock"));
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path).map_err(|e| {
        format!(
            "バックアップ排他ロックファイルのオープンに失敗しました ({}): {e}",
            lock_path.display()
        )
    })?;
    match file.try_lock() {
        Ok(()) => Ok(Some(NamespaceBackupLockGuard { _file: file })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(format!(
            "バックアップ排他ロックの試行取得に失敗しました ({}): {e}",
            lock_path.display()
        )),
    }
}

pub fn acquire_namespace_backup_lock_with_shutdown(
    backup_dir: &Path,
    ns_tag: &str,
    timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<NamespaceBackupLockGuard, String> {
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためバックアップ排他ロック取得を中断しました".to_string());
    }
    let _ = ensure_durable_private_dir(backup_dir)
        .map_err(|e| format!("バックアップ排他ロック用ディレクトリ作成失敗: {e}"))?;
    let lock_path = backup_dir.join(format!("{BACKUP_LOCK_PREFIX}{ns_tag}.lock"));
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&lock_path).map_err(|e| {
        format!(
            "バックアップ排他ロックファイルのオープンに失敗しました ({}): {e}",
            lock_path.display()
        )
    })?;
    acquire_file_lock_bounded(&file, &lock_path, timeout, shutdown_rx)?;
    Ok(NamespaceBackupLockGuard { _file: file })
}

#[cfg(test)]
pub fn acquire_namespace_backup_lock(
    backup_dir: &Path,
    ns_tag: &str,
) -> Result<NamespaceBackupLockGuard, String> {
    acquire_namespace_backup_lock_with_shutdown(
        backup_dir,
        ns_tag,
        DEFAULT_BACKUP_LOCK_TIMEOUT,
        None,
    )
}

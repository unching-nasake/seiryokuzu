#[cfg(test)]
use super::private_dir::check_injected_dir_sync_failure;
#[cfg(windows)]
use super::private_dir::windows_move_file_ex_write_through;
use super::private_dir::{
    collect_unsynced_ancestors, ensure_durable_private_dir, ensure_durable_private_dir_for_db,
    normalize_path_for_identity, path_try_exists, paths_refer_to_same_file, sync_dir_durable,
    DirDurabilityStatus,
};
use chrono::Utc;
use rand::Rng;
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

const BACKUP_OWNER_ID_KEY: &str = "backup_owner_id";
const DEPLOY_ID_FILENAME: &str = ".seiryokuzu_deploy_id";
const BACKUP_STATE_PREFIX: &str = ".seiryokuzu_backup_state_";
const BACKUP_LOCK_PREFIX: &str = ".seiryokuzu_backup_lock_";
const BACKUP_STATE_PENDING_PREFIX: &str = "pending:";
const BACKUP_STATE_COMMITTED_PREFIX: &str = "committed:";
const DEFAULT_BACKUP_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const BACKUP_LOCK_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

fn is_shutdown_requested(shutdown_rx: Option<&watch::Receiver<bool>>) -> bool {
    shutdown_rx.is_some_and(|rx| *rx.borrow())
}

#[cfg(test)]
struct LockContentionObserver {
    count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
fn lock_contention_observers(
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
fn notify_lock_contention_once(lock_path: &Path) {
    let key = normalize_path_for_identity(lock_path);
    if let Some(observer) = lock_contention_observers().lock().unwrap().get(&key) {
        observer
            .count
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        observer.notify.notify_waiters();
    }
}

fn acquire_file_lock_bounded(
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
fn try_acquire_namespace_backup_lock(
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

#[cfg(test)]
static FAIL_PROTECTED_COMMIT_PATHS: std::sync::OnceLock<
    parking_lot::Mutex<std::collections::HashSet<PathBuf>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
type PrePublishSnapshotSyncSlot = std::sync::Arc<parking_lot::Mutex<Option<PathBuf>>>;

#[cfg(test)]
static FAIL_PRE_PUBLISH_SNAPSHOT_SYNC_DIRS: std::sync::OnceLock<
    parking_lot::Mutex<std::collections::HashMap<String, PrePublishSnapshotSyncSlot>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) struct PrePublishSnapshotSyncFailureGuard {
    key: String,
    triggered_path: PrePublishSnapshotSyncSlot,
}

#[cfg(test)]
impl PrePublishSnapshotSyncFailureGuard {
    pub(crate) fn triggered_path(&self) -> Option<PathBuf> {
        self.triggered_path.lock().clone()
    }
}

#[cfg(test)]
impl Drop for PrePublishSnapshotSyncFailureGuard {
    fn drop(&mut self) {
        if let Some(map) = FAIL_PRE_PUBLISH_SNAPSHOT_SYNC_DIRS.get() {
            let mut guard = map.lock();
            if guard
                .get(&self.key)
                .is_some_and(|slot| std::sync::Arc::ptr_eq(slot, &self.triggered_path))
            {
                guard.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
pub fn inject_next_protected_commit_failure(backup_dir: &Path, ns_tag: &str) {
    let path = backup_protected_state_path(backup_dir, ns_tag);
    FAIL_PROTECTED_COMMIT_PATHS
        .get_or_init(|| parking_lot::Mutex::new(std::collections::HashSet::new()))
        .lock()
        .insert(path);
}

/// テスト用: 指定バックアップ先で次に実行される「公開直前の一時 snapshot.db 本体の同期」を1回だけ失敗させる
#[cfg(test)]
pub(crate) fn inject_next_pre_publish_snapshot_sync_failure(
    backup_dir: &Path,
) -> PrePublishSnapshotSyncFailureGuard {
    let key = normalize_path_for_identity(backup_dir);
    let triggered_path = std::sync::Arc::new(parking_lot::Mutex::new(None));
    FAIL_PRE_PUBLISH_SNAPSHOT_SYNC_DIRS
        .get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .insert(key.clone(), std::sync::Arc::clone(&triggered_path));
    PrePublishSnapshotSyncFailureGuard {
        key,
        triggered_path,
    }
}

#[cfg(test)]
fn take_injected_protected_commit_failure(path: &Path) -> bool {
    FAIL_PROTECTED_COMMIT_PATHS
        .get()
        .map(|set| set.lock().remove(path))
        .unwrap_or(false)
}

#[cfg(test)]
fn take_injected_pre_publish_snapshot_sync_failure(
    backup_dir: Option<&Path>,
    snapshot_path: &Path,
) -> bool {
    let Some(dir) = backup_dir else {
        return false;
    };
    let key = normalize_path_for_identity(dir);
    let Some(slot) = FAIL_PRE_PUBLISH_SNAPSHOT_SYNC_DIRS
        .get()
        .and_then(|map| map.lock().remove(&key))
    else {
        return false;
    };
    *slot.lock() = Some(snapshot_path.to_path_buf());
    true
}

/// ファイル本体の永続化（fsync / FlushFileBuffers）を確認する
fn sync_file_path(path: &Path) -> Result<(), String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    // Windows の FlushFileBuffers は書き込み権限付きハンドルが必要なため write(true) を付与する
    #[cfg(windows)]
    opts.write(true);
    let file = opts
        .open(path)
        .map_err(|e| format!("ファイル同期用オープン失敗 ({}): {e}", path.display()))?;
    file.sync_all()
        .map_err(|e| format!("ファイル本体の永続化(sync_all)失敗 ({}): {e}", path.display()))
}

/// バックアップ作成失敗の分類（最終名への公開前か、未確定コピーが残り得る公開後かを型で区別する）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupCreateError {
    /// 最終名への公開前に失敗した（最終名の未確定コピーは残っていない）
    PrePublish(String),
    /// 最終名への公開後に失敗した（親同期失敗・属性取得失敗等、最終名の未確定コピーが残り得る）
    PostPublish(String),
}

impl BackupCreateError {
    pub fn into_message(self) -> String {
        match self {
            Self::PrePublish(msg) | Self::PostPublish(msg) => msg,
        }
    }
}

impl std::fmt::Display for BackupCreateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PrePublish(msg) | Self::PostPublish(msg) => f.write_str(msg),
        }
    }
}

#[cfg(test)]
fn injected_post_publish_metadata_failure_dirs(
) -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static DIRS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    DIRS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

#[cfg(test)]
pub(crate) fn inject_next_post_publish_metadata_failure(backup_dir: &Path) {
    let key = normalize_path_for_identity(backup_dir);
    injected_post_publish_metadata_failure_dirs()
        .lock()
        .unwrap()
        .insert(key);
}

#[cfg(test)]
fn take_injected_post_publish_metadata_failure(backup_dir: &Path) -> bool {
    let key = normalize_path_for_identity(backup_dir);
    injected_post_publish_metadata_failure_dirs()
        .lock()
        .unwrap()
        .remove(&key)
}

/// 対象 OS の永続化確認付きでリネーム公開を行う（公開前失敗と公開後同期失敗を型で区別する）
fn durable_rename_classified(
    src: &Path,
    dst: &Path,
    replace_existing: bool,
) -> Result<(), BackupCreateError> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    {
        if !replace_existing && dst.exists() {
            return Err(BackupCreateError::PrePublish(format!(
                "公開先ファイルが既に存在します: {}",
                dst.display()
            )));
        }
        std::fs::rename(src, dst).map_err(|e| {
            BackupCreateError::PrePublish(format!("ファイル公開リネーム失敗 ({}): {e}", dst.display()))
        })?;
        sync_dir_durable(parent).map_err(BackupCreateError::PostPublish)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        windows_move_file_ex_write_through(src, dst, replace_existing).map_err(|e| {
            BackupCreateError::PrePublish(format!(
                "ファイル公開リネーム(MOVEFILE_WRITE_THROUGH)失敗 ({}): {e}",
                dst.display()
            ))
        })?;
        // 公開後のファイル本体とテスト注入フックの同期確認を行う（ここ以降の失敗は公開後失敗）
        #[cfg(test)]
        if check_injected_dir_sync_failure(parent) {
            return Err(BackupCreateError::PostPublish(format!(
                "テスト注入による親ディレクトリ同期失敗 ({})",
                parent.display()
            )));
        }
        #[cfg(not(test))]
        let _ = parent;
        sync_file_path(dst).map_err(BackupCreateError::PostPublish)?;
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dst, replace_existing, parent);
        Err(BackupCreateError::PrePublish(
            "対象 OS で耐久性付きファイル公開が未対応のため処理を中止しました".to_string(),
        ))
    }
}

/// 対象 OS の永続化確認付きでリネーム公開を行う（Unix: rename + 親dir fsync、Windows: MoveFileExW(WRITE_THROUGH) + 本体 FlushFileBuffers）
pub fn durable_rename(src: &Path, dst: &Path, replace_existing: bool) -> Result<(), String> {
    durable_rename_classified(src, dst, replace_existing).map_err(BackupCreateError::into_message)
}

pub fn backup_protected_state_path(backup_dir: &Path, ns_tag: &str) -> PathBuf {
    backup_dir.join(format!("{BACKUP_STATE_PREFIX}{ns_tag}.txt"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackupProtectedState {
    Committed {
        filename: String,
        confirmed_unix: Option<i64>,
    },
    Pending {
        pending_filename: String,
        last_confirmed_filename: Option<String>,
        last_confirmed_unix: Option<i64>,
        unconfirmed_count: u32,
    },
}

impl BackupProtectedState {
    fn last_confirmed(&self) -> (Option<String>, Option<i64>) {
        match self {
            Self::Committed {
                filename,
                confirmed_unix,
            } => (Some(filename.clone()), *confirmed_unix),
            Self::Pending {
                last_confirmed_filename,
                last_confirmed_unix,
                ..
            } => (last_confirmed_filename.clone(), *last_confirmed_unix),
        }
    }

    fn unconfirmed_count(&self) -> u32 {
        match self {
            Self::Committed { .. } => 0,
            Self::Pending {
                unconfirmed_count, ..
            } => *unconfirmed_count,
        }
    }

    fn serialize(&self) -> String {
        match self {
            Self::Committed {
                filename,
                confirmed_unix,
            } => {
                let mut out = format!("{BACKUP_STATE_COMMITTED_PREFIX}{filename}\n");
                if let Some(ts) = confirmed_unix {
                    out.push_str(&format!("confirmed_unix={ts}\n"));
                }
                out
            }
            Self::Pending {
                pending_filename,
                last_confirmed_filename,
                last_confirmed_unix,
                unconfirmed_count,
            } => {
                let mut out = format!("{BACKUP_STATE_PENDING_PREFIX}{pending_filename}\n");
                if let Some(prev) = last_confirmed_filename {
                    out.push_str(&format!("last_confirmed_filename={prev}\n"));
                }
                if let Some(ts) = last_confirmed_unix {
                    out.push_str(&format!("last_confirmed_unix={ts}\n"));
                }
                out.push_str(&format!("unconfirmed_count={unconfirmed_count}\n"));
                out
            }
        }
    }
}

fn parse_backup_protected_state(raw: &str, ns_tag: &str) -> Result<BackupProtectedState, String> {
    let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return Err("保護対象バックアップ情報が空です".to_string());
    };
    if let Some(filename) = first.strip_prefix(BACKUP_STATE_COMMITTED_PREFIX) {
        if !is_owned_backup_filename(filename, ns_tag) {
            return Err(format!(
                "保護対象バックアップ情報のファイル名 ({filename}) がこの環境に一致しないため世代整理を中止しました"
            ));
        }
        let mut confirmed_unix = None;
        for line in lines {
            if let Some(v) = line.strip_prefix("confirmed_unix=") {
                if let Ok(ts) = v.trim().parse::<i64>() {
                    if ts > 0 {
                        confirmed_unix = Some(ts);
                    }
                }
            }
        }
        return Ok(BackupProtectedState::Committed {
            filename: filename.to_string(),
            confirmed_unix,
        });
    }
    if let Some(pending_filename) = first.strip_prefix(BACKUP_STATE_PENDING_PREFIX) {
        let mut last_confirmed_filename = None;
        let mut last_confirmed_unix = None;
        let mut unconfirmed_count: Option<u32> = None;
        for line in lines {
            if let Some(v) = line.strip_prefix("last_confirmed_filename=") {
                let trimmed = v.trim();
                if is_owned_backup_filename(trimmed, ns_tag) {
                    last_confirmed_filename = Some(trimmed.to_string());
                }
            } else if let Some(v) = line.strip_prefix("last_confirmed_unix=") {
                if let Ok(ts) = v.trim().parse::<i64>() {
                    if ts > 0 {
                        last_confirmed_unix = Some(ts);
                    }
                }
            } else if let Some(v) = line.strip_prefix("unconfirmed_count=") {
                if let Ok(cnt) = v.trim().parse::<u32>() {
                    unconfirmed_count = Some(cnt);
                }
            }
        }
        return Ok(BackupProtectedState::Pending {
            pending_filename: pending_filename.to_string(),
            last_confirmed_filename,
            last_confirmed_unix,
            unconfirmed_count: unconfirmed_count.unwrap_or(1),
        });
    }
    Err("保護対象バックアップ情報の形式が不正なため世代整理を中止しました".to_string())
}

fn read_backup_protected_state_for_tag(
    backup_dir: &Path,
    ns_tag: &str,
) -> Result<Option<BackupProtectedState>, String> {
    let state_path = backup_protected_state_path(backup_dir, ns_tag);
    let raw = match std::fs::read_to_string(&state_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "保護対象バックアップ情報の読み込みに失敗しました ({}): {e}",
                state_path.display()
            ));
        }
    };
    parse_backup_protected_state(&raw, ns_tag).map(Some)
}

fn write_backup_protected_state(
    backup_dir: &Path,
    ns_tag: &str,
    state: &BackupProtectedState,
    rollback_pending: Option<&BackupProtectedState>,
) -> Result<(), String> {
    let state_path = backup_protected_state_path(backup_dir, ns_tag);
    let is_commit = matches!(state, BackupProtectedState::Committed { .. });
    #[cfg(test)]
    if is_commit && take_injected_protected_commit_failure(&state_path) {
        return Err("テスト注入による保護情報確定の書き込み失敗".to_string());
    }
    let content = state.serialize();

    let tmp_name = format!(
        "{BACKUP_STATE_PREFIX}{ns_tag}.tmp.{}.{}",
        std::process::id(),
        rand::random::<u32>()
    );
    let tmp_path = backup_dir.join(tmp_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = opts.open(&tmp_path)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "バックアップ保護情報の一時ファイル書き込み失敗 ({}): {e}",
            tmp_path.display()
        ));
    }
    if let Err(e) = durable_rename(&tmp_path, &state_path, true) {
        let _ = std::fs::remove_file(&tmp_path);
        // 新規確定 (rollback_pending = Some) の公開後同期に失敗した場合のみ、可視の committed: を
        // 残したまま戻らないよう直前の確定履歴を保った未確定 (pending:) へ戻す。
        // 既存確定の再確認 (rollback_pending = None) が失敗した場合は元の正常な確定記録をそのまま保持する。
        if is_commit {
            if let Some(pending) = rollback_pending {
                let rollback_text = pending.serialize();
                if std::fs::write(&state_path, rollback_text.as_bytes()).is_err() {
                    let _ = std::fs::remove_file(&state_path);
                }
            }
        }
        return Err(format!(
            "バックアップ保護情報の更新・永続化に失敗しました ({}): {e}",
            state_path.display()
        ));
    }
    Ok(())
}

fn load_committed_protected_backup_state_for_tag(
    backup_dir: &Path,
    ns_tag: &str,
) -> Result<Option<(String, Option<i64>)>, String> {
    match read_backup_protected_state_for_tag(backup_dir, ns_tag)? {
        None => Ok(None),
        Some(BackupProtectedState::Committed {
            filename,
            confirmed_unix,
        }) => Ok(Some((filename, confirmed_unix))),
        Some(BackupProtectedState::Pending { .. }) => Err(
            "最新バックアップの保護情報が未確定（作成中断または保護情報の保存失敗）のため、世代整理を中止しました"
                .to_string(),
        ),
    }
}

#[cfg(test)]
fn load_committed_protected_backup_filename_for_tag(
    backup_dir: &Path,
    ns_tag: &str,
) -> Result<Option<String>, String> {
    Ok(load_committed_protected_backup_state_for_tag(backup_dir, ns_tag)?.map(|(name, _)| name))
}

/// 保存先ディレクトリに永続化された環境別の確定済み保護対象バックアップファイル名を読み込む。
/// - DB ファイル外（保存先）に記録するため、DB をバックアップから復元しても巻き戻らない
/// - コピー開始前に `pending:` へ切り替えるため、作成中断や確定書き込み失敗時は未確定としてエラーを返し削除を中止する
#[cfg(test)]
pub fn load_committed_protected_backup_filename(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(ns_tag) = resolve_backup_namespace_tag(owner_id, db_path, explicit_deploy_id)? else {
        return Err(
            "環境のデプロイ識別子が確認できないため、保護すべき最新バックアップを特定できません"
                .to_string(),
        );
    };
    load_committed_protected_backup_filename_for_tag(backup_dir, &ns_tag)
}

fn is_valid_backup_owner_id(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn deploy_id_file_path(db_path: &Path) -> Option<PathBuf> {
    if db_path == Path::new(":memory:") {
        return None;
    }
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Some(parent.join(DEPLOY_ID_FILENAME))
}

fn generate_hex_id_12() -> String {
    let bytes: [u8; 6] = rand::thread_rng().gen();
    let mut generated = String::with_capacity(12);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut generated, "{byte:02x}");
    }
    generated
}

fn read_deploy_id_file(id_path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(id_path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if is_valid_backup_owner_id(trimmed) {
                Ok(Some(trimmed.to_string()))
            } else {
                Err(format!(
                    "デプロイ識別子ファイル ({}) の形式が不正です",
                    id_path.display()
                ))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "デプロイ識別子ファイル ({}) の読み込みに失敗しました: {e}",
            id_path.display()
        )),
    }
}

fn acquire_deploy_id_lock_with_timeout(
    parent: &Path,
    timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<std::fs::File, String> {
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子ロック取得を中断しました".to_string());
    }
    let lock_path = parent.join(format!("{DEPLOY_ID_FILENAME}.lock"));
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_opts.mode(0o600);
    }
    let lock_file = lock_opts.open(&lock_path).map_err(|e| {
        format!(
            "デプロイ識別子ロックファイル ({}) のオープンに失敗しました: {e}",
            lock_path.display()
        )
    })?;
    acquire_file_lock_bounded(&lock_file, &lock_path, timeout, shutdown_rx)?;
    if is_shutdown_requested(shutdown_rx) {
        let _ = lock_file.unlock();
        return Err("サーバーシャットダウン中のためデプロイ識別子ロック取得を中断しました".to_string());
    }
    Ok(lock_file)
}

fn acquire_deploy_id_lock_with_shutdown(
    parent: &Path,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<std::fs::File, String> {
    acquire_deploy_id_lock_with_timeout(parent, DEFAULT_BACKUP_LOCK_TIMEOUT, shutdown_rx)
}

fn try_acquire_deploy_id_lock(parent: &Path) -> Result<Option<std::fs::File>, String> {
    let lock_path = parent.join(format!("{DEPLOY_ID_FILENAME}.lock"));
    let mut lock_opts = std::fs::OpenOptions::new();
    lock_opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_opts.mode(0o600);
    }
    let lock_file = lock_opts.open(&lock_path).map_err(|e| {
        format!(
            "デプロイ識別子ロックファイル ({}) のオープンに失敗しました: {e}",
            lock_path.display()
        )
    })?;
    match lock_file.try_lock() {
        Ok(()) => Ok(Some(lock_file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(format!(
            "デプロイ識別子ロックの試行取得に失敗しました ({}): {e}",
            lock_path.display()
        )),
    }
}

/// DB コピーに含まれない環境固有のデプロイ識別子を読み込む（期限・停止通知監視付き）。
pub fn load_deploy_id_with_timeout_and_shutdown(
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
    timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<Option<String>, String> {
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子読み込みを中断しました".to_string());
    }
    if let Some(explicit) = explicit_deploy_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(explicit.to_string()));
    }
    let Some(id_path) = deploy_id_file_path(db_path) else {
        return Ok(None);
    };
    match path_try_exists(&id_path) {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(e) => {
            return Err(format!(
                "デプロイ識別子ファイル ({}) の存在確認に失敗しました: {e}",
                id_path.display()
            ));
        }
    }
    let parent = id_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let _lock = acquire_deploy_id_lock_with_timeout(parent, timeout, shutdown_rx)?;
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子読み込みを中断しました".to_string());
    }
    let Some(id) = read_deploy_id_file(&id_path)? else {
        return Ok(None);
    };
    // 公開直後のクラッシュ等で親ディレクトリ未同期の ID をそのまま採用しないよう永続化を確認する
    sync_file_path(&id_path)?;
    sync_dir_durable(parent)?;
    Ok(Some(id))
}

/// ノンブロッキングでデプロイ識別子を読み込む（起動時一時ファイル掃除用: ID ロック競合中は待たずに `Ok(None)`）
fn try_load_deploy_id(
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
) -> Result<Option<String>, String> {
    if let Some(explicit) = explicit_deploy_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(explicit.to_string()));
    }
    let Some(id_path) = deploy_id_file_path(db_path) else {
        return Ok(None);
    };
    match path_try_exists(&id_path) {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(e) => {
            return Err(format!(
                "デプロイ識別子ファイル ({}) の存在確認に失敗しました: {e}",
                id_path.display()
            ));
        }
    }
    let parent = id_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(_lock) = try_acquire_deploy_id_lock(parent)? else {
        return Ok(None);
    };
    let Some(id) = read_deploy_id_file(&id_path)? else {
        return Ok(None);
    };
    sync_file_path(&id_path)?;
    sync_dir_durable(parent)?;
    Ok(Some(id))
}

/// 環境固有のデプロイ識別子を取得し、未作成なら DB 親ディレクトリへ一時ファイル経由で原子的に生成・永続化する（停止通知監視付き）。
pub fn ensure_deploy_id_with_shutdown(
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<String, String> {
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子確保を中断しました".to_string());
    }
    if let Some(explicit) = explicit_deploy_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(explicit.to_string());
    }
    let Some(id_path) = deploy_id_file_path(db_path) else {
        return Err("インメモリ DB にはデプロイ識別子を永続化できません".to_string());
    };
    let parent = id_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let _ = ensure_durable_private_dir_for_db(parent, Some(db_path))
        .map_err(|e| format!("デプロイ識別子用ディレクトリ作成失敗: {e}"))?;

    // 通常公開と代替リネーム、既存読込の同期確認をすべて同一排他ロック下で直列化する
    let _lock = acquire_deploy_id_lock_with_shutdown(parent, shutdown_rx)?;
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子確保を中断しました".to_string());
    }
    if let Some(existing) = read_deploy_id_file(&id_path)? {
        sync_file_path(&id_path)?;
        sync_dir_durable(parent)?;
        return Ok(existing);
    }
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためデプロイ識別子書き込みを中断しました".to_string());
    }

    let generated = generate_hex_id_12();
    let tmp_path = parent.join(format!(
        "{DEPLOY_ID_FILENAME}.tmp.{}.{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = opts.open(&tmp_path)?;
        file.write_all(generated.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!(
            "デプロイ識別子一時ファイル ({}) の書き込みに失敗しました: {e}",
            tmp_path.display()
        ));
    }
    if is_shutdown_requested(shutdown_rx) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("サーバーシャットダウン中のためデプロイ識別子公開を中断しました".to_string());
    }

    // 既存ファイルを絶対に上書きせず対象自身を耐久性付きで公開する:
    // - Unix: hard_link + 対象本体同期 + 親ディレクトリ fsync（hard_link 非対応 FS は同ロック下で上書きなしリネーム）
    // - Windows: hard_link は WRITE_THROUGH 非対応のため、同ロック下で対象自身を MoveFileExW(MOVEFILE_WRITE_THROUGH, 上書きなし) で公開＋対象本体 FlushFileBuffers
    #[cfg(unix)]
    {
        match std::fs::hard_link(&tmp_path, &id_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp_path);
                sync_file_path(&id_path)?;
                sync_dir_durable(parent)?;
                Ok(generated)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp_path);
                let existing = read_deploy_id_file(&id_path)?.ok_or_else(|| {
                    format!(
                        "デプロイ識別子ファイル ({}) の再読み込みに失敗しました",
                        id_path.display()
                    )
                })?;
                sync_file_path(&id_path)?;
                sync_dir_durable(parent)?;
                Ok(existing)
            }
            Err(_) => {
                if let Some(existing) = read_deploy_id_file(&id_path)? {
                    let _ = std::fs::remove_file(&tmp_path);
                    sync_file_path(&id_path)?;
                    sync_dir_durable(parent)?;
                    return Ok(existing);
                }
                if let Err(re) = durable_rename(&tmp_path, &id_path, false) {
                    let _ = std::fs::remove_file(&tmp_path);
                    return Err(format!(
                        "デプロイ識別子ファイル ({}) の公開に失敗しました: {re}",
                        id_path.display()
                    ));
                }
                Ok(generated)
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Some(existing) = read_deploy_id_file(&id_path)? {
            let _ = std::fs::remove_file(&tmp_path);
            sync_file_path(&id_path)?;
            sync_dir_durable(parent)?;
            return Ok(existing);
        }
        if let Err(re) = durable_rename(&tmp_path, &id_path, false) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!(
                "デプロイ識別子ファイル ({}) の公開に失敗しました: {re}",
                id_path.display()
            ));
        }
        Ok(generated)
    }
}

/// 環境固有のデプロイ識別子を取得し、未作成なら DB 親ディレクトリへ一時ファイル経由で原子的に生成・永続化する。
#[cfg(test)]
pub fn ensure_deploy_id(
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
) -> Result<String, String> {
    ensure_deploy_id_with_shutdown(db_path, explicit_deploy_id, None)
}

/// DB 内永続 ID・環境固有デプロイ識別子・正規化 DB パスの組からバックアップ名前空間タグ（12桁小文字16進数）を算出する。
/// - 同一環境（同デプロイID・同パス）への通常復元: 3要素がすべて一致するため履歴を維持する
/// - 同一コンテナ内パスの別新規 DB: owner_id / deploy_id が異なるため分離される
/// - 同じコンテナ内パスを使う別環境への複製 DB: deploy_id が DB コピーに含まれないため元 DB と分離される
pub fn backup_namespace_tag_for_deploy(
    owner_id: &str,
    deploy_id: &str,
    db_path: &Path,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"v2\0");
    hasher.update(owner_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(deploy_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalize_path_for_identity(db_path).as_bytes());
    let digest = hasher.finalize();
    let mut tag = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write;
        let _ = write!(&mut tag, "{byte:02x}");
    }
    tag
}

/// 環境を識別できる場合のみバックアップ名前空間タグを解決する（期限・停止通知監視付き・未識別なら `Ok(None)`）。
pub fn resolve_backup_namespace_tag_with_timeout_and_shutdown(
    owner_id: &str,
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
    timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<Option<String>, String> {
    if !is_valid_backup_owner_id(owner_id) {
        return Ok(None);
    }
    let Some(deploy_id) = load_deploy_id_with_timeout_and_shutdown(
        db_path,
        explicit_deploy_id,
        timeout,
        shutdown_rx,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(backup_namespace_tag_for_deploy(
        owner_id,
        &deploy_id,
        db_path,
    )))
}

/// 環境を識別できる場合のみバックアップ名前空間タグを解決する（停止通知監視付き・未識別なら `Ok(None)`）。
pub fn resolve_backup_namespace_tag_with_shutdown(
    owner_id: &str,
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<Option<String>, String> {
    resolve_backup_namespace_tag_with_timeout_and_shutdown(
        owner_id,
        db_path,
        explicit_deploy_id,
        DEFAULT_BACKUP_LOCK_TIMEOUT,
        shutdown_rx,
    )
}

/// 環境を識別できる場合のみバックアップ名前空間タグを解決する（未識別なら `Ok(None)`）。
pub fn resolve_backup_namespace_tag(
    owner_id: &str,
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
) -> Result<Option<String>, String> {
    resolve_backup_namespace_tag_with_shutdown(owner_id, db_path, explicit_deploy_id, None)
}

/// ノンブロッキングでバックアップ名前空間タグを解決する（起動時一時ファイル掃除用: デプロイIDロック競合時は `Ok(None)`）
fn try_resolve_backup_namespace_tag(
    owner_id: &str,
    db_path: &Path,
    explicit_deploy_id: Option<&str>,
) -> Result<Option<String>, String> {
    if !is_valid_backup_owner_id(owner_id) {
        return Ok(None);
    }
    let Some(deploy_id) = try_load_deploy_id(db_path, explicit_deploy_id)? else {
        return Ok(None);
    };
    Ok(Some(backup_namespace_tag_for_deploy(
        owner_id,
        &deploy_id,
        db_path,
    )))
}

#[cfg(test)]
pub fn backup_namespace_tag(owner_id: &str, db_path: &Path) -> String {
    let deploy_id = ensure_deploy_id(db_path, None).expect("テスト用デプロイ識別子確保失敗");
    backup_namespace_tag_for_deploy(owner_id, &deploy_id, db_path)
}

/// DB 内に永続化されたバックアップ所有元 ID（12桁の小文字16進数）を読み込む。
/// 同一コンテナ内パスを使う別 DB 同士がバックアップ先を共有しても衝突しないよう、パスではなく DB 個別の識別子を使う。
pub async fn load_backup_owner_id(pool: &SqlitePool) -> Result<Option<String>, String> {
    match super::load_setting_strict(pool, BACKUP_OWNER_ID_KEY).await {
        Ok(Some(raw)) => {
            let trimmed = raw.trim();
            if is_valid_backup_owner_id(trimmed) {
                Ok(Some(trimmed.to_string()))
            } else {
                tracing::warn!(
                    "backup_owner_id の形式が不正です ({:?})。未設定扱いとして処理します",
                    raw
                );
                Ok(None)
            }
        }
        Ok(None) => Ok(None),
        Err(e) => Err(format!("backup_owner_id の読み込みに失敗しました: {e}")),
    }
}

/// DB 固有のバックアップ所有元 ID を取得し、未採番ならランダム採番して DB に永続化する。
pub async fn ensure_backup_owner_id(pool: &SqlitePool) -> Result<String, String> {
    if let Some(existing) = load_backup_owner_id(pool).await? {
        return Ok(existing);
    }
    let bytes: [u8; 6] = rand::thread_rng().gen();
    let mut generated = String::with_capacity(12);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut generated, "{byte:02x}");
    }
    let mut tx = super::begin_immediate(pool)
        .await
        .map_err(|e| format!("backup_owner_id 採番TX開始失敗: {e}"))?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT value FROM game_settings WHERE key = ?")
            .bind(BACKUP_OWNER_ID_KEY)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| format!("backup_owner_id 再確認失敗: {e}"))?;
    if let Some(raw) = current {
        let trimmed = raw.trim();
        if is_valid_backup_owner_id(trimmed) {
            tx.commit()
                .await
                .map_err(|e| format!("backup_owner_id 確認TXコミット失敗: {e}"))?;
            return Ok(trimmed.to_string());
        }
    }
    super::save_setting_in_tx(&mut tx, BACKUP_OWNER_ID_KEY, &generated)
        .await
        .map_err(|e| format!("backup_owner_id 保存失敗: {e}"))?;
    tx.commit()
        .await
        .map_err(|e| format!("backup_owner_id 採番TXコミット失敗: {e}"))?;
    Ok(generated)
}

fn is_valid_backup_stamp(stamp: &str) -> bool {
    let mut parts = stamp.split('_');
    let (Some(date), Some(time)) = (parts.next(), parts.next()) else {
        return false;
    };
    if date.len() != 8
        || time.len() != 6
        || chrono::NaiveDateTime::parse_from_str(&format!("{date}_{time}"), "%Y%m%d_%H%M%S").is_err()
    {
        return false;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (Some(ms), seq, None) => {
            ms.len() == 3
                && ms.bytes().all(|b| b.is_ascii_digit())
                && seq.is_none_or(|s| {
                    s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()) && s != "00"
                })
        }
        _ => false,
    }
}

fn is_owned_backup_filename(name: &str, owner_tag: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("seiryokuzu_backup_")
        .and_then(|s| s.strip_suffix(".db"))
    else {
        return false;
    };
    let Some(stamp) = rest
        .strip_prefix(owner_tag)
        .and_then(|s| s.strip_prefix('_'))
    else {
        return false;
    };
    is_valid_backup_stamp(stamp)
}

fn is_any_seiryokuzu_backup_or_temp_filename(name: &str) -> bool {
    if is_seiryokuzu_backup_filename(name) {
        return true;
    }
    name.starts_with(".seiryokuzu_backup_") && name.contains(".tmp.")
}

/// バックアップ先ディレクトリが稼働中 DB 本体と衝突していないことを掃除・作成前に検証する
pub fn validate_backup_dir_for_db(backup_dir: &Path, db_path: &Path) -> Result<(), String> {
    if db_path == Path::new(":memory:") {
        return Err("インメモリ DB はバックアップ対象にできません".into());
    }
    if paths_refer_to_same_file(backup_dir, db_path) {
        return Err(format!(
            "バックアップ先ディレクトリ ({}) が稼働中の DB 本体 ({}) と衝突しているため処理を拒否しました",
            backup_dir.display(),
            db_path.display()
        ));
    }
    if db_path
        .parent()
        .is_some_and(|parent| paths_refer_to_same_file(parent, backup_dir))
    {
        if let Some(fname) = db_path.file_name().and_then(|s| s.to_str()) {
            if is_any_seiryokuzu_backup_or_temp_filename(fname) {
                return Err(format!(
                    "稼働中の DB 本体 ({}) がバックアップ先ディレクトリ ({}) 内でバックアップファイル名と衝突しているため処理を拒否しました",
                    db_path.display(),
                    backup_dir.display()
                ));
            }
        }
    }
    Ok(())
}

extern "C" {
    fn sqlite3_interrupt(db: *mut std::ffi::c_void);
}

// SQLite ワーカーが実行を始める前の interrupt は無効なので、終了確認まで繰り返す。
async fn interrupt_until_finished(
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
async fn interrupt_retries_until_worker_finishes() {
    let calls = std::cell::Cell::new(0);
    let mut query = Box::pin(tokio::time::sleep(std::time::Duration::from_millis(250)));
    interrupt_until_finished(&mut query, || calls.set(calls.get() + 1)).await;
    assert_eq!(calls.get(), 3);
    assert!(query.is_elapsed());
}

#[cfg(test)]
#[tokio::test]
async fn vacuum_interrupt_before_start_is_retried_on_running_sqlite_worker() {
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
pub(super) struct TempBackupFileGuard(pub(super) Option<std::path::PathBuf>);

impl TempBackupFileGuard {
    pub(super) fn defuse(&mut self) {
        self.0 = None;
    }
}

fn remove_temp_backup_file_with_retry(path: &Path) {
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
fn cleanup_stale_backup_temps_for_db(backup_dir: &Path, db_path: &Path, owner_tag: &str) {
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
async fn backup_database_with_shutdown_classified(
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

/// DB バックアップファイルのメタ情報
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct BackupFileInfo {
    pub filename: String,
    pub size_bytes: u64,
    pub modified_unix: i64,
}

/// バックアップ作成の部分成功理由（整理のみ再試行の可否を呼び出し元・UI へ正確に伝える）
#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackupPartialReason {
    /// 保護情報は確定済みだが古い世代の削除に失敗した（コピーを増やさず整理のみ再試行可能）
    RotationFailed,
    /// コピーは作成済みだが保護情報の確定に失敗した（未確定のため整理のみの再試行は不可）
    ProtectionCommitFailed,
}

/// バックアップ作成と世代整理の結果（コピー成功後の保護確定失敗・削除失敗を区別する）
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct BackupCreateOutcome {
    pub auto_prune_removed_count: usize,
    pub backup: BackupFileInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_reason: Option<BackupPartialReason>,
}

impl BackupCreateOutcome {
    pub fn can_retry_rotation(&self) -> bool {
        self.partial_reason == Some(BackupPartialReason::RotationFailed)
    }
}

fn is_legacy_untagged_backup_filename(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("seiryokuzu_backup_")
        .and_then(|s| s.strip_suffix(".db"))
    else {
        return false;
    };
    is_valid_backup_stamp(rest)
}

/// 369da27 時代の DB パス単独タグ（`SHA256(normalized_db_path)` の先頭6バイト・12桁小文字16進数）
pub fn legacy_path_only_tag(db_path: &Path) -> String {
    let identity = normalize_path_for_identity(db_path);
    let digest = Sha256::digest(identity.as_bytes());
    let mut tag = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write;
        let _ = write!(&mut tag, "{byte:02x}");
    }
    tag
}

fn legacy_v1_namespace_tag(owner_id: &str, db_path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(owner_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalize_path_for_identity(db_path).as_bytes());
    let digest = hasher.finalize();
    let mut tag = String::with_capacity(12);
    for byte in &digest[..6] {
        use std::fmt::Write;
        let _ = write!(&mut tag, "{byte:02x}");
    }
    tag
}

/// 形式をまたいで日時・連番の降順に並べるためのソートキーを抽出する。
/// 返り値: `(タイムスタンプ部 "YYYYMMDD_HHMMSS_mmm", 連番 (なし=0), 元のファイル名)`
fn extract_backup_sort_key(filename: &str) -> (&str, u32, &str) {
    let Some(stamp) = backup_filename_stamp(filename) else {
        return ("", 0, filename);
    };
    // stamp は "YYYYMMDD_HHMMSS_mmm"（19文字）または "YYYYMMDD_HHMMSS_mmm_<seq>"
    if stamp.len() > 19 {
        let base = &stamp[..19];
        let seq = stamp[20..].parse::<u32>().unwrap_or(0);
        (base, seq, filename)
    } else {
        (stamp, 0, filename)
    }
}

pub fn is_managed_backup_filename(name: &str) -> bool {
    is_seiryokuzu_backup_filename(name)
}

fn is_seiryokuzu_backup_filename(name: &str) -> bool {
    backup_filename_stamp(name).is_some()
}

/// 一覧の受理と並び順で同じ形式を使う。世代整理の所有元判定は別途行う。
fn backup_filename_stamp(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("seiryokuzu_backup_")?.strip_suffix(".db")?;
    if is_valid_backup_stamp(rest) {
        return Some(rest);
    }
    let (tag, stamp) = rest.split_once('_')?;
    (matches!(tag.len(), 12 | 16)
        && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && is_valid_backup_stamp(stamp))
        .then_some(stamp)
}

fn list_backups_matching(
    backup_dir: &Path,
    predicate: impl Fn(&str, &Path) -> bool,
) -> Result<Vec<BackupFileInfo>, String> {
    match path_try_exists(backup_dir) {
        Ok(false) => return Ok(Vec::new()),
        Ok(true) => {}
        Err(e) => {
            return Err(format!(
                "バックアップディレクトリ存在確認失敗 ({}): {}",
                backup_dir.display(),
                e
            ));
        }
    }
    let entries = std::fs::read_dir(backup_dir)
        .map_err(|e| format!("バックアップディレクトリ読込失敗: {}", e))?;
    let mut backups = Vec::new();
    for entry_res in entries {
        let entry = entry_res
            .map_err(|e| format!("バックアップディレクトリエントリ読込失敗: {}", e))?;
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "バックアップファイル種別取得失敗 ({}): {}",
                    entry.path().display(),
                    e
                ));
            }
        };
        if !ft.is_file() {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().into_owned();
        if !predicate(&filename, &entry.path()) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "バックアップファイル属性取得失敗 ({}): {}",
                    entry.path().display(),
                    e
                ));
            }
        };
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        backups.push(BackupFileInfo {
            filename,
            size_bytes: meta.len(),
            modified_unix,
        });
    }
    backups.sort_by(|a, b| {
        extract_backup_sort_key(&b.filename).cmp(&extract_backup_sort_key(&a.filename))
    });
    Ok(backups)
}

/// 指定ディレクトリ内のオンライン DB バックアップ一覧を新しい順で返す（全所有元・旧形式を含む）
#[cfg(test)]
pub fn list_backups(backup_dir: &Path) -> Result<Vec<BackupFileInfo>, String> {
    list_backups_matching(backup_dir, |name, _| is_seiryokuzu_backup_filename(name))
}

/// 指定所有元 ID と環境・DB パスに帰属するオンラインバックアップ一覧のみを新しい順で返す（他DB分・複製元分・帰属不明の旧世代・稼働中本体は除外）
pub fn list_backups_for_owner(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
) -> Result<Vec<BackupFileInfo>, String> {
    let Some(ns_tag) = resolve_backup_namespace_tag(owner_id, db_path, explicit_deploy_id)? else {
        return Ok(Vec::new());
    };
    list_backups_matching(backup_dir, |name, path| {
        is_owned_backup_filename(name, &ns_tag) && !paths_refer_to_same_file(path, db_path)
    })
}

/// 自動バックアップ基準時刻の照合結果（記録なし・未確定・確認不能を区別する）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupTimestampResolution {
    /// 確定済みバックアップの時刻を確認できた（`None` はバックアップ記録なし＝正常な初回）
    Confirmed {
        latest_confirmed_unix: Option<i64>,
    },
    /// 公開同期失敗・作成中断による未確定コピーが残っている（既知の確定済み時刻と永続未確定件数を保持）
    UnconfirmedPending {
        last_confirmed_unix: Option<i64>,
        unconfirmed_count: u32,
    },
    /// ロック競合・タイムアウト・読込失敗・停止要求等で確認不能（初回扱いして現在時刻を保存しない）
    Unavailable {
        reason: String,
        interrupted: bool,
    },
}

/// 停止通知・ロック期限付きで、公開同期失敗の未確定コピーを除外した確定済みバックアップ時刻を照合する。
/// デプロイIDロックと名前空間ロックの両方へ停止通知を渡し、確認不能時は `Unavailable` を返す。
pub fn resolve_confirmed_backup_timestamp_for_owner_with_shutdown(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
    lock_timeout: std::time::Duration,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> BackupTimestampResolution {
    if is_shutdown_requested(shutdown_rx) {
        return BackupTimestampResolution::Unavailable {
            reason: "サーバーシャットダウン中のためバックアップ時刻照合を中断しました".to_string(),
            interrupted: true,
        };
    }
    let deadline = std::time::Instant::now() + lock_timeout;
    let ns_tag = match resolve_backup_namespace_tag_with_timeout_and_shutdown(
        owner_id,
        db_path,
        explicit_deploy_id,
        lock_timeout,
        shutdown_rx,
    ) {
        Ok(Some(tag)) => tag,
        Ok(None) => {
            return BackupTimestampResolution::Confirmed {
                latest_confirmed_unix: None,
            };
        }
        Err(reason) => {
            // エラー文字列の内容（パス中の「シャットダウン」等）ではなく停止通知の状態だけで中断を判定する
            let interrupted = is_shutdown_requested(shutdown_rx);
            return BackupTimestampResolution::Unavailable {
                reason,
                interrupted,
            };
        }
    };
    match path_try_exists(backup_dir) {
        Ok(false) => {
            return BackupTimestampResolution::Confirmed {
                latest_confirmed_unix: None,
            };
        }
        Ok(true) => {}
        Err(e) => {
            return BackupTimestampResolution::Unavailable {
                reason: format!(
                    "バックアップディレクトリ存在確認失敗 ({}): {e}",
                    backup_dir.display()
                ),
                interrupted: is_shutdown_requested(shutdown_rx),
            };
        }
    }
    #[cfg(windows)]
    {
        match collect_unsynced_ancestors(backup_dir, Some(db_path)) {
            Ok(check) if check.legacy_empty_warning.is_some() || !check.verified_unsynced.is_empty() => {
                let reason = check.legacy_empty_warning.unwrap_or_else(|| {
                    format!(
                        "バックアップ保存先 ({}) に未同期階層マーカーが残っているため、永続化確認できる保存先へ切り替えるまで時刻確定を保留します",
                        backup_dir.display()
                    )
                });
                return BackupTimestampResolution::Unavailable {
                    reason,
                    interrupted: is_shutdown_requested(shutdown_rx),
                };
            }
            Ok(_) => {}
            Err(reason) => {
                return BackupTimestampResolution::Unavailable {
                    reason,
                    interrupted: is_shutdown_requested(shutdown_rx),
                };
            }
        }
    }
    let remaining_timeout = deadline.saturating_duration_since(std::time::Instant::now());
    let _ns_lock = match acquire_namespace_backup_lock_with_shutdown(
        backup_dir,
        &ns_tag,
        remaining_timeout,
        shutdown_rx,
    ) {
        Ok(guard) => guard,
        Err(reason) => {
            let interrupted = is_shutdown_requested(shutdown_rx);
            return BackupTimestampResolution::Unavailable {
                reason,
                interrupted,
            };
        }
    };
    let list = match list_backups_matching(backup_dir, |name, path| {
        is_owned_backup_filename(name, &ns_tag) && !paths_refer_to_same_file(path, db_path)
    }) {
        Ok(l) => l,
        Err(reason) => {
            return BackupTimestampResolution::Unavailable {
                reason,
                interrupted: false,
            };
        }
    };
    match read_backup_protected_state_for_tag(backup_dir, &ns_tag) {
        Ok(Some(BackupProtectedState::Committed {
            filename,
            confirmed_unix,
        })) => {
            let matched = list.iter().find(|b| b.filename == filename);
            if let Some(b) = matched {
                let latest = confirmed_unix
                    .filter(|&ts| ts > 0)
                    .or_else(|| (b.modified_unix > 0).then_some(b.modified_unix));
                match latest {
                    Some(ts) => BackupTimestampResolution::Confirmed {
                        latest_confirmed_unix: Some(ts),
                    },
                    None => BackupTimestampResolution::Unavailable {
                        reason: format!(
                            "確定済みバックアップ ({}) の有効な更新時刻を取得できないため初回扱いせず再照合します",
                            b.filename
                        ),
                        interrupted: false,
                    },
                }
            } else {
                let disk_unconfirmed = (list.len() as u32).max(1);
                BackupTimestampResolution::UnconfirmedPending {
                    last_confirmed_unix: None,
                    unconfirmed_count: disk_unconfirmed,
                }
            }
        }
        Ok(Some(BackupProtectedState::Pending {
            last_confirmed_filename,
            last_confirmed_unix,
            unconfirmed_count,
            ..
        })) => {
            // 最後に確定確認できた成功名と時刻だけを信頼し、先に失敗したコピーをファイル名順で成功扱いしない
            let latest = last_confirmed_filename.as_deref().and_then(|confirmed_name| {
                list.iter()
                    .find(|b| b.filename == confirmed_name)
                    .and_then(|b| {
                        last_confirmed_unix
                            .filter(|&ts| ts > 0)
                            .or_else(|| (b.modified_unix > 0).then_some(b.modified_unix))
                    })
            });
            let disk_unconfirmed = list
                .iter()
                .filter(|b| last_confirmed_filename.as_deref() != Some(b.filename.as_str()))
                .count() as u32;
            BackupTimestampResolution::UnconfirmedPending {
                last_confirmed_unix: latest,
                unconfirmed_count: unconfirmed_count.max(disk_unconfirmed),
            }
        }
        Ok(None) => {
            if list.is_empty() {
                // 現行形式コピーも保護記録も存在しない真の初回状態
                BackupTimestampResolution::Confirmed {
                    latest_confirmed_unix: None,
                }
            } else {
                // 現行形式 (v2) のコピーは必ず保護記録と対で確定するため、保護記録が欠損した現行コピーを
                // 更新時刻だけで確定扱いせず未確定として扱う
                BackupTimestampResolution::UnconfirmedPending {
                    last_confirmed_unix: None,
                    unconfirmed_count: (list.len() as u32).max(1),
                }
            }
        }
        Err(reason) => BackupTimestampResolution::Unavailable {
            reason,
            interrupted: false,
        },
    }
}

/// 従来のパス単独タグ形式（369da27）・DB 内 ID だけのタグ形式・v1 パスハッシュ形式・タグなし旧形式など、
/// 帰属未確認の旧形式バックアップを管理画面での別表示（自動整理対象外）用に日時・連番の降順で返す。
/// 帰属が確認できないファイルは自動で移動・削除せず、他環境の現行 v2 バックアップは含めない。
pub fn list_unverified_legacy_backups(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: Option<&str>,
    explicit_deploy_id: Option<&str>,
) -> Result<(Vec<BackupFileInfo>, Option<&'static str>), String> {
    let valid_owner = owner_id.filter(|id| is_valid_backup_owner_id(id));
    let current_ns_tag = match valid_owner {
        Some(id) => resolve_backup_namespace_tag(id, db_path, explicit_deploy_id).ok().flatten(),
        None => None,
    };
    // 旧サーバーの16桁タグは表示専用。保護状態の照合・世代整理には使用しない。
    let (old_scope, warning) = match try_load_deploy_id(db_path, None) {
        Ok(id) => (id.map(|id| compute_scope_id_from_deploy_id(&id, db_path)), None),
        Err(err) => {
            tracing::warn!("旧バックアップの環境識別子を照合できません: {err}");
            (None, Some("旧環境識別子を読み取れないため、16桁タグの旧バックアップを一覧から除外しました。"))
        }
    };
    let path_only_tag = legacy_path_only_tag(db_path);
    let v1_tag = valid_owner.map(|id| legacy_v1_namespace_tag(id, db_path));
    let backups = list_backups_matching(backup_dir, |name, path| {
        if paths_refer_to_same_file(path, db_path) {
            return false;
        }
        if current_ns_tag
            .as_deref()
            .is_some_and(|tag| is_owned_backup_filename(name, tag))
        {
            return false;
        }
        if is_legacy_untagged_backup_filename(name) {
            return true;
        }
        if old_scope.as_deref().is_some_and(|tag| is_owned_backup_filename(name, tag))
            || is_owned_backup_filename(name, &path_only_tag) {
            return true;
        }
        if valid_owner.is_some_and(|id| is_owned_backup_filename(name, id)) {
            return true;
        }
        if v1_tag
            .as_deref()
            .is_some_and(|tag| is_owned_backup_filename(name, tag))
        {
            return true;
        }
        false
    })?;
    Ok((backups, warning))
}

/// 名前空間のプロセス間排他ロック保持下で世代整理を実行する内部ヘルパー
fn rotate_backups_for_tag_unlocked(
    backup_dir: &Path,
    db_path: &Path,
    ns_tag: &str,
    keep_count: usize,
    protected_filename: Option<&str>,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<usize, String> {
    if keep_count == 0 {
        return Ok(0);
    }
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためバックアップ世代整理を中断しました".to_string());
    }
    let existing = list_backups_matching(backup_dir, |name, path| {
        is_owned_backup_filename(name, ns_tag) && !paths_refer_to_same_file(path, db_path)
    })?;
    let to_delete: Vec<BackupFileInfo> = match protected_filename {
        Some(protected) => {
            if !existing.iter().any(|entry| entry.filename == protected) {
                return Err(format!(
                    "保護対象の最新バックアップ ({protected}) が保存先に見つからないため世代整理を中止しました"
                ));
            }
            existing
                .into_iter()
                .filter(|entry| entry.filename != protected)
                .skip(keep_count - 1)
                .collect()
        }
        None => existing.into_iter().skip(keep_count).collect(),
    };
    let mut deleted = 0usize;
    let mut errors = Vec::new();
    for old in to_delete {
        if is_shutdown_requested(shutdown_rx) {
            return Err("サーバーシャットダウン中のためバックアップ世代整理を中断しました".to_string());
        }
        let old_path = backup_dir.join(&old.filename);
        if paths_refer_to_same_file(&old_path, db_path) {
            let msg = format!(
                "世代整理対象 ({}) が稼働中 DB 本体と一致したため削除を中止しました",
                old_path.display()
            );
            tracing::error!("{}", msg);
            errors.push(msg);
            continue;
        }
        match std::fs::remove_file(&old_path) {
            Ok(()) => deleted += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(
                    "古いバックアップファイルの削除に失敗しました ({}): {}",
                    old_path.display(),
                    e
                );
                errors.push(format!("{}: {}", old.filename, e));
            }
        }
    }
    if !errors.is_empty() {
        return Err(format!(
            "バックアップ世代整理に失敗しました: {}",
            errors.join("; ")
        ));
    }
    Ok(deleted)
}

/// 当該所有元 ID と環境に帰属するバックアップファイルの世代整理のみを実行する（プロセス間ロック付き）
#[cfg(test)]
pub fn rotate_backups_for_owner(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
    keep_count: usize,
    protected_filename: Option<&str>,
) -> Result<usize, String> {
    if keep_count == 0 || !is_valid_backup_owner_id(owner_id) {
        return Ok(0);
    }
    validate_backup_dir_for_db(backup_dir, db_path)?;
    let Some(ns_tag) = resolve_backup_namespace_tag(owner_id, db_path, explicit_deploy_id)? else {
        return Err(
            "環境のデプロイ識別子が確認できないためバックアップ世代整理を中止しました".to_string(),
        );
    };
    let _ns_lock = acquire_namespace_backup_lock(backup_dir, &ns_tag)?;
    rotate_backups_for_tag_unlocked(
        backup_dir,
        db_path,
        &ns_tag,
        keep_count,
        protected_filename,
        None,
    )
}

/// プロセス間ロックを保持したまま、保存先の確定済み保護名読込から世代整理の削除完了までを一体で実行する
#[cfg(test)]
pub fn rotate_backups_with_committed_protection(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
    keep_count: usize,
) -> Result<(String, usize), String> {
    rotate_backups_with_committed_protection_with_shutdown(
        backup_dir,
        db_path,
        owner_id,
        explicit_deploy_id,
        keep_count,
        None,
    )
}

/// シャットダウン検知付きで、プロセス間ロック保持下に保護名読込から削除完了までを一体実行する
pub fn rotate_backups_with_committed_protection_with_shutdown(
    backup_dir: &Path,
    db_path: &Path,
    owner_id: &str,
    explicit_deploy_id: Option<&str>,
    keep_count: usize,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<(String, usize), String> {
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためバックアップ世代整理を中断しました".to_string());
    }
    if !is_valid_backup_owner_id(owner_id) {
        return Err(
            "保護すべき最新バックアップが特定できないため、世代整理のみの再試行を中止しました"
                .to_string(),
        );
    }
    validate_backup_dir_for_db(backup_dir, db_path)?;
    let Some(ns_tag) = resolve_backup_namespace_tag_with_shutdown(
        owner_id,
        db_path,
        explicit_deploy_id,
        shutdown_rx,
    )?
    else {
        return Err(
            "環境のデプロイ識別子が確認できないため、保護すべき最新バックアップを特定できません"
                .to_string(),
        );
    };
    let _ns_lock = acquire_namespace_backup_lock_with_shutdown(
        backup_dir,
        &ns_tag,
        DEFAULT_BACKUP_LOCK_TIMEOUT,
        shutdown_rx,
    )?;
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためバックアップ世代整理を中断しました".to_string());
    }
    // 新規作成した未同期の保存先階層が残っている場合は、永続化確認できる環境のみ再同期し、保証できない環境では自動削除を止める
    if let DirDurabilityStatus::Unconfirmed { reason } =
        ensure_durable_private_dir_for_db(backup_dir, Some(db_path))?
    {
        return Err(reason);
    }
    let Some((protected_name, confirmed_unix)) =
        load_committed_protected_backup_state_for_tag(backup_dir, &ns_tag)?
    else {
        return Err(
            "保護すべき最新バックアップが特定できないため、世代整理のみの再試行を中止しました"
                .to_string(),
        );
    };
    // 可視の committed: をそのまま永続化済みとみなさず、削除前に保護記録自身の永続化を確認する
    #[cfg(unix)]
    {
        let _ = confirmed_unix;
        let state_path = backup_protected_state_path(backup_dir, &ns_tag);
        sync_file_path(&state_path)?;
        sync_dir_durable(backup_dir)?;
    }
    #[cfg(windows)]
    {
        // 既存確定記録の同内容再確認経路（新規確定と分離）:
        // 失敗しても元の確定名・時刻を壊さずそのまま保持し、今回だけ削除を見送る
        let confirmed_state = BackupProtectedState::Committed {
            filename: protected_name.clone(),
            confirmed_unix,
        };
        write_backup_protected_state(backup_dir, &ns_tag, &confirmed_state, None)?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        return Err(
            "対象 OS で保護記録の永続化確認ができないためバックアップ自動整理を中止しました"
                .to_string(),
        );
    }
    if is_shutdown_requested(shutdown_rx) {
        return Err("サーバーシャットダウン中のためバックアップ世代整理を中断しました".to_string());
    }
    let deleted = rotate_backups_for_tag_unlocked(
        backup_dir,
        db_path,
        &ns_tag,
        keep_count,
        Some(&protected_name),
        shutdown_rx,
    )?;
    Ok((protected_name, deleted))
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

const KNOWN_BACKUP_STAGING_FILES: &[&str] = &[
    "snapshot.db",
    "snapshot.db-wal",
    "snapshot.db-shm",
    "snapshot.db-journal",
];

/// バックアップ一時作業ディレクトリ内の既知の一時ファイルのみを削除し、空になった場合のみディレクトリを除去する。
/// 未知のファイルやサブディレクトリが含まれる場合は削除せず警告ログを出して保全する。
fn cleanup_known_backup_staging_dir(dir: &Path, retry_on_busy: bool) {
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

fn remove_temp_backup_dir_with_retry(path: &Path) {
    cleanup_known_backup_staging_dir(path, true);
}

/// 非公開の一時作業ディレクトリを終了・中断時に自動削除する RAII ガード
struct TempBackupStageDirGuard(Option<std::path::PathBuf>);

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
fn create_private_staging_dir(dir: &Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

fn is_canonical_positive_u32_decimal(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || s.starts_with('0') {
        return false;
    }
    s.parse::<u32>().is_ok_and(|v| v > 0)
}

/// 非負 `i64`（`Utc::now().timestamp_nanos_opt().filter(|&n| n >= 0).unwrap_or(0)`）の正規 10 進表記（`0` は許可・先頭余剰ゼロ不可）か検証する
fn is_canonical_non_negative_i64_decimal(s: &str) -> bool {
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
fn is_exact_backup_temp_name(name: &str, scope: &str, expect_dir: bool) -> bool {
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

fn normalized_path_identity(path: &Path) -> String {
    let norm = crate::config::resolve_normalized_path(path);
    let s = norm.to_string_lossy();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        s.to_ascii_lowercase()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        s.into_owned()
    }
}

pub(super) fn compute_scope_id_from_deploy_id(deploy_id: &str, db_path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let identity = format!("{}\0{}", deploy_id, normalized_path_identity(db_path));
    let digest = Sha256::digest(identity.as_bytes());
    hex::encode(&digest[..8])
}

pub fn auto_prune_unsupported_reason() -> Option<&'static str> {
    #[cfg(unix)]
    {
        None
    }
    #[cfg(not(unix))]
    {
        Some(
            "非Unix環境では公開名の異常終了後永続化を保証できないため、保持世代上限による自動削除を見送ります。不要な旧世代は手動で整理してください",
        )
    }
}

//! バックアップ保護状態ファイルの永続化・原子リネーム・テスト用障害注入。

use super::identity::is_owned_backup_filename;
#[cfg(test)]
use super::identity::resolve_backup_namespace_tag;
use super::*;
use std::path::{Path, PathBuf};

#[cfg(test)]
pub(super) static FAIL_PROTECTED_COMMIT_PATHS: std::sync::OnceLock<
    parking_lot::Mutex<std::collections::HashSet<PathBuf>>,
> = std::sync::OnceLock::new();

#[cfg(test)]
type PrePublishSnapshotSyncSlot = std::sync::Arc<parking_lot::Mutex<Option<PathBuf>>>;

#[cfg(test)]
pub(super) static FAIL_PRE_PUBLISH_SNAPSHOT_SYNC_DIRS: std::sync::OnceLock<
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
pub(super) fn take_injected_protected_commit_failure(path: &Path) -> bool {
    FAIL_PROTECTED_COMMIT_PATHS
        .get()
        .map(|set| set.lock().remove(path))
        .unwrap_or(false)
}

#[cfg(test)]
pub(super) fn take_injected_pre_publish_snapshot_sync_failure(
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
pub(super) fn sync_file_path(path: &Path) -> Result<(), String> {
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


#[cfg(test)]
pub(super) fn injected_post_publish_metadata_failure_dirs(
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
pub(super) fn take_injected_post_publish_metadata_failure(backup_dir: &Path) -> bool {
    let key = normalize_path_for_identity(backup_dir);
    injected_post_publish_metadata_failure_dirs()
        .lock()
        .unwrap()
        .remove(&key)
}

/// 対象 OS の永続化確認付きでリネーム公開を行う（公開前失敗と公開後同期失敗を型で区別する）
pub(super) fn durable_rename_classified(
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
pub(super) enum BackupProtectedState {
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
    pub(super) fn last_confirmed(&self) -> (Option<String>, Option<i64>) {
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

    pub(super) fn unconfirmed_count(&self) -> u32 {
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

pub(super) fn parse_backup_protected_state(raw: &str, ns_tag: &str) -> Result<BackupProtectedState, String> {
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

pub(super) fn read_backup_protected_state_for_tag(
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

pub(super) fn write_backup_protected_state(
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

pub(super) fn load_committed_protected_backup_state_for_tag(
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
pub(super) fn load_committed_protected_backup_filename_for_tag(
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

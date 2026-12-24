//! SQLite オンラインバックアップ・世代保護・ローテーション・一時ファイル掃除。

mod execute;
mod identity;
mod list_rotate;
mod lock;
mod protected_state;

pub(super) use super::private_dir::{
    ensure_durable_private_dir, ensure_durable_private_dir_for_db, normalize_path_for_identity,
    path_try_exists, paths_refer_to_same_file, sync_dir_durable, DirDurabilityStatus,
};
pub(super) use super::{
    begin_immediate, load_setting_strict, restrict_file_permissions_0600_strict,
    save_setting_in_tx,
};
#[cfg(test)]
pub(super) use super::private_dir::check_injected_dir_sync_failure;
#[cfg(windows)]
pub(super) use super::private_dir::{
    collect_unsynced_ancestors, windows_move_file_ex_write_through,
};

pub use execute::cleanup_stale_backup_temps_on_startup_for_owner;
#[cfg(test)]
pub use execute::{
    backup_database, create_timestamped_backup, create_timestamped_backup_with_deploy_id,
    create_timestamped_backup_with_shutdown,
};
#[cfg(test)]
pub(in crate::db) use execute::TempBackupFileGuard;
#[cfg(test)]
pub(in crate::db) use identity::compute_scope_id_from_deploy_id;
pub use execute::create_timestamped_backup_with_shutdown_classified;

pub use identity::load_backup_owner_id;
#[cfg(test)]
pub use identity::{
    backup_namespace_tag, backup_namespace_tag_for_deploy, ensure_backup_owner_id,
    ensure_deploy_id,
};

pub use list_rotate::{
    is_managed_backup_filename, list_backups_for_owner, list_unverified_legacy_backups,
    resolve_confirmed_backup_timestamp_for_owner_with_shutdown,
    rotate_backups_with_committed_protection_with_shutdown, BackupTimestampResolution,
};
#[cfg(test)]
pub use list_rotate::{
    legacy_path_only_tag, list_backups, rotate_backups_for_owner,
    rotate_backups_with_committed_protection,
};

#[cfg(test)]
pub use lock::{acquire_namespace_backup_lock, acquire_namespace_backup_lock_with_shutdown};
#[cfg(test)]
pub(crate) use lock::LockContentionWatchGuard;

#[cfg(test)]
pub use protected_state::{
    backup_protected_state_path, durable_rename, inject_next_protected_commit_failure,
    load_committed_protected_backup_filename,
};
#[cfg(test)]
pub(crate) use protected_state::{
    inject_next_post_publish_metadata_failure, inject_next_pre_publish_snapshot_sync_failure,
};

use tokio::sync::watch;

pub(super) const BACKUP_OWNER_ID_KEY: &str = "backup_owner_id";
pub(super) const DEPLOY_ID_FILENAME: &str = ".seiryokuzu_deploy_id";
pub(super) const BACKUP_STATE_PREFIX: &str = ".seiryokuzu_backup_state_";
pub(super) const BACKUP_LOCK_PREFIX: &str = ".seiryokuzu_backup_lock_";
pub(super) const BACKUP_STATE_PENDING_PREFIX: &str = "pending:";
pub(super) const BACKUP_STATE_COMMITTED_PREFIX: &str = "committed:";
pub(super) const DEFAULT_BACKUP_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub(super) const BACKUP_LOCK_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

pub(super) fn is_shutdown_requested(shutdown_rx: Option<&watch::Receiver<bool>>) -> bool {
    shutdown_rx.is_some_and(|rx| *rx.borrow())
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

mod backup;
mod board;
mod cleanup;
pub(crate) mod support;
pub(crate) mod ceasefire_terms;
pub(crate) mod ceasefires;
pub(crate) mod timelapse_diplomacy;
pub(crate) mod wars;
mod factions;
mod logs;
mod notifications;
mod private_dir;
mod reconcile;
mod schema;
mod sessions;
mod settings;
pub(crate) mod sqlite_version;
#[cfg(test)]
mod tests;

/// 所属変更・リセット時に自動塗り設定の版番号を全フィールドまとめて +1 する SQL 式。
/// 脱退・追放・解散・併合・分離独立・再加入前に作成された旧設定保存を確実に 409 で失効させる。
macro_rules! bump_auto_paint_versions_sql {
    () => {
        "json_object('version', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'enabled', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'pct', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'ap_mode', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'reserve_ap', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'mode', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'target_layers', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'targets', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'strategy', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'strategy_faction_id', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'membership_reset', json('true'))"
    };
}
pub(crate) use bump_auto_paint_versions_sql;

macro_rules! bump_auto_paint_versions_on_join_sql {
    () => {
        "json_object('version', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'enabled', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'pct', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'ap_mode', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'reserve_ap', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'mode', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'target_layers', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'targets', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'strategy', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'strategy_faction_id', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1, 'membership_reset', CASE WHEN json_valid(auto_paint_versions) AND json_extract(auto_paint_versions, '$.membership_reset') = 1 THEN json('true') ELSE json('false') END)"
    };
}
pub(crate) use bump_auto_paint_versions_on_join_sql;

pub use backup::{
    auto_prune_unsupported_reason, is_managed_backup_filename,
    cleanup_stale_backup_temps_on_startup_for_owner,
    create_timestamped_backup_with_shutdown_classified, list_backups_for_owner,
    list_unverified_legacy_backups, load_backup_owner_id,
    resolve_confirmed_backup_timestamp_for_owner_with_shutdown,
    rotate_backups_with_committed_protection_with_shutdown, BackupCreateError, BackupCreateOutcome,
    BackupPartialReason, BackupTimestampResolution,
};
pub use private_dir::check_backup_dir_durability_before_auto_backup;
#[cfg(test)]
pub use private_dir::inject_dir_sync_failure_on_nth_call;
#[cfg(test)]
pub(crate) use private_dir::{
    ensure_private_dir, ensure_private_dir_marking_unsynced, inject_next_marker_write_failure,
    rename_dir_noreplace, AccessDeniedPathGuard, UNSYNCED_DIR_MARKER,
};
#[cfg(test)]
pub use backup::{
    acquire_namespace_backup_lock, acquire_namespace_backup_lock_with_shutdown, backup_database,
    backup_namespace_tag, backup_namespace_tag_for_deploy, backup_protected_state_path,
    create_timestamped_backup, create_timestamped_backup_with_deploy_id,
    create_timestamped_backup_with_shutdown, durable_rename,
    ensure_backup_owner_id, ensure_deploy_id,
    inject_next_protected_commit_failure,
    legacy_path_only_tag, list_backups, load_committed_protected_backup_filename,
    rotate_backups_for_owner, rotate_backups_with_committed_protection,
};
#[cfg(test)]
pub(crate) use backup::{
    inject_next_post_publish_metadata_failure, inject_next_pre_publish_snapshot_sync_failure,
    LockContentionWatchGuard,
};
pub use board::{
    apply_timelapse_retention, archive_timelapse_in_tx,
    build_new_board_in_memory, delete_encirclement_cells_in_tx, finalize_season_rollover_in_tx,
    load_existing_board_only, load_map_meta, persist_board_chunks_in_tx,
    reset_season_entities_in_tx, save_chunks_in_tx, save_development_chunks_in_tx,
    save_painter_chunks_in_tx, upsert_encirclement_cells_in_tx,
    prepare_encirclement_diff, sync_encirclement_diff_in_tx, EncirclementDiff,
};
#[cfg(test)]
pub use board::{
    persist_board_in_tx, init_and_persist_new_board_in_tx, load_or_init_board, replace_encirclement_in_tx,
    save_chunks_batch, save_painter_chunks_batch,
};
pub use cleanup::{
    checkpoint_wal_periodic_ex, checkpoint_wal_truncate, cleanup_old_data_with_shutdown,
};
#[cfg(test)]
pub use cleanup::{checkpoint_wal_periodic, cleanup_old_data};
pub(crate) use factions::{reconcile_auto_paint_for_factions_in_tx, remove_faction_at_tick, RemovalReason};
pub use factions::{
    annex_faction_in_tx_at_tick, dissolve_faction_in_tx_at_tick, increment_war_captures_in_tx,
    reconcile_auto_paint_after_war_end_in_tx, upsert_faction_history_tx, war_pair,
};
#[cfg(test)]
pub use factions::{annex_faction_in_tx, dissolve_faction_in_tx};
#[cfg(test)]
pub use logs::insert_player_log_logged;
pub use logs::{
    compress_cells_to_spans, fetch_distinct_log_seasons, format_faction_extinction_summary,
    insert_player_log, serialize_highlight_cells,
    serialize_highlight_spans, PlayerLogInput, LOG_VISIBILITY_ADMIN_ONLY,
    LOG_VISIBILITY_DIPLOMACY_PARTIES, LOG_VISIBILITY_FACTION, LOG_VISIBILITY_FACTION_MANAGER,
    LOG_VISIBILITY_FACTION_MANAGER_ONLY, LOG_VISIBILITY_PUBLIC, MAX_LOG_HIGHLIGHT_CELLS,
};
#[cfg(test)]
pub use notifications::{clear_user_notifications, list_user_notifications};
pub use notifications::{
    clear_user_notifications_up_to, insert_user_notifications,
    insert_user_notifications_for_all_users_in_tx, insert_user_notifications_in_tx,
    insert_user_notifications_returning_ids_in_tx,
    list_user_notifications_in_tx, insert_proposal_notifications_in_tx,
    mark_action_notifications_read_for_targets_in_tx, mark_action_notifications_read_in_tx,
    mark_user_action_notifications_read_in_tx,
    mark_user_notifications_read, mark_user_notifications_read_up_to, max_user_notification_id,
    NewUserNotification, MAX_NOTIF_PER_CATEGORY, MAX_NOTIF_TOTAL,
};
pub use reconcile::reconcile_board_and_db_on_startup;
pub use sessions::{
    cleanup_expired_sessions, enforce_admin_session_limit_in_tx, enforce_user_session_limit_in_tx,
};
#[cfg(test)]
pub use sessions::{enforce_admin_session_limit, enforce_user_session_limit};
pub use settings::{
    load_ap_config, load_cost_config, load_faction_name_max_len, load_game_rules,
    load_game_title, load_point_unit, load_setting_strict, save_cost_config_tx, save_game_rules_tx, save_setting, save_setting_in_tx,
};
#[cfg(test)]
pub use settings::load_setting;

use chrono::Utc;
pub(crate) use schema::{has_persistent_db_data_readonly, PERSISTENT_DATA_TABLES};
use schema::create_schema;

#[cfg(test)]
pub(crate) async fn migrate_test_db(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    create_schema(pool).await
}
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
};
use sqlx::{Connection, SqliteConnection, SqlitePool};
use std::path::Path;

/// 辞書順比較でも時系列が逆転しない固定桁（ナノ秒9桁・UTC 'Z'）の RFC3339 文字列を返す
pub fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// 同一DBに対する複数プロセスの同時起動を防ぐプロセス間排他ロック
pub struct DbProcessLock {
    _file: std::fs::File,
    /// 旧バージョンが残した `<db>.lock` が存在する場合に、内容を変更せず共有ロックで旧版との重なりを防ぐ互換ハンドル
    _legacy_compat_file: Option<std::fs::File>,
}

/// 移行期間の互換排他: 旧ロックファイル (`<canonical_db>.lock`) が既に通常ファイルとして存在する場合のみ
/// 読み取り専用で共有ロックを取得し、旧版との同時起動を双方から防ぐ（新規作成・書き換え・切り詰めは一切行わない）
fn try_acquire_legacy_compat_lock(canonical_db: &Path) -> Result<Option<std::fs::File>, String> {
    let mut legacy_os = canonical_db.as_os_str().to_os_string();
    legacy_os.push(".lock");
    let legacy_path = std::path::PathBuf::from(legacy_os);

    let meta = match std::fs::symlink_metadata(&legacy_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "旧DB排他ロックファイルの確認に失敗しました ({}): {}",
                legacy_path.display(),
                e
            ));
        }
    };
    if !meta.file_type().is_file() {
        return Ok(None);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(&legacy_path)
        .map_err(|e| {
            format!(
                "旧DB排他ロックファイルを開けませんでした ({}): {}",
                legacy_path.display(),
                e
            )
        })?;
    match file.try_lock_shared() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "同一DB ({}) は旧バージョンのプロセスで起動中のため起動を中止しました（旧ロックファイル: {}）。旧プロセスを完全に停止してから起動してください",
            canonical_db.display(),
            legacy_path.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!(
            "旧DB排他ロックとの互換排他取得に失敗しました ({}): {}",
            legacy_path.display(),
            e
        )),
    }
}

const DB_LOCK_DIR_NAME: &str = ".seiryokuzu-locks";
const DB_LOCK_MAGIC: &[u8] = b"seiryokuzu-db-lock-v1\n";

fn db_process_lock_path(canonical_db: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    use sha2::{Digest, Sha256};

    let parent = canonical_db
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("DB親ディレクトリを特定できません: {}", canonical_db.display()))?;
    let lock_dir = parent.join(DB_LOCK_DIR_NAME);
    let key = {
        let s = canonical_db.to_string_lossy();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            s.to_ascii_lowercase()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            s.into_owned()
        }
    };
    let digest = Sha256::digest(key.as_bytes());
    let lock_file = lock_dir.join(format!("db-{}.lock", hex::encode(&digest[..8])));
    Ok((lock_dir, lock_file))
}

/// 実起動で一度確定し、安全検査・プロセス間排他・SQLite で共有する DB 実体パス
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDbPath(std::path::PathBuf);

impl ResolvedDbPath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> std::path::PathBuf {
        self.0
    }
}

#[cfg(test)]
pub(crate) fn db_process_lock_path_for_test(db_path: &Path) -> Result<std::path::PathBuf, String> {
    let canonical = resolve_runtime_db_path(db_path, true)?;
    Ok(db_process_lock_path(&canonical)?.1)
}

/// 親ディレクトリ経路にリンク先未作成のシンボリックリンクや非ディレクトリが含まれないか検証する
fn reject_dangling_or_non_dir_ancestors(parent: &Path) -> Result<(), String> {
    for ancestor in parent.ancestors() {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let canon = std::fs::canonicalize(ancestor).map_err(|e| {
                        format!(
                            "DB親パス ({}) にリンク先が未作成のシンボリックリンクが含まれるため起動を中止しました: {}",
                            ancestor.display(),
                            e
                        )
                    })?;
                    let target_meta = std::fs::metadata(&canon).map_err(|e| {
                        format!(
                            "DB親パスのリンク先確認に失敗しました ({}): {}",
                            canon.display(),
                            e
                        )
                    })?;
                    if !target_meta.is_dir() {
                        return Err(format!(
                            "DB親パス ({}) がディレクトリではありません",
                            ancestor.display()
                        ));
                    }
                } else if !meta.file_type().is_dir() {
                    return Err(format!(
                        "DB親パス ({}) がディレクトリではありません",
                        ancestor.display()
                    ));
                }
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "DB親パスの確認に失敗しました ({}): {}",
                    ancestor.display(),
                    e
                ));
            }
        }
    }
    Ok(())
}

/// 対象パスが既に存在する場合（シンボリックリンク含む）にリンク先・ファイル種別・ハードリンクを検査し、正規化実体パスを返す
fn inspect_existing_db_path(path: &Path) -> Result<Option<std::path::PathBuf>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(sym_meta) => {
            let is_symlink = sym_meta.file_type().is_symlink();
            let canonical = std::fs::canonicalize(path).map_err(|e| {
                if is_symlink && e.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "DBパス ({}) はリンク先が未作成のシンボリックリンクのため起動を中止しました",
                        path.display()
                    )
                } else {
                    format!("DBパスの正規化に失敗しました ({}): {}", path.display(), e)
                }
            })?;
            let canonical = crate::config::normalize_verbatim_prefix(canonical);
            let meta = std::fs::metadata(&canonical).map_err(|e| {
                format!("DBファイルの属性確認に失敗しました ({}): {}", canonical.display(), e)
            })?;
            if !meta.is_file() {
                return Err(format!(
                    "DBパスが通常ファイルではありません: {}",
                    canonical.display()
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() > 1 {
                    return Err(format!(
                        "ハードリンクされた DB ファイル ({}) はプロセス間排他の一意性を保証できないため起動を中止しました",
                        canonical.display()
                    ));
                }
            }
            Ok(Some(canonical))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("DBパスの確認に失敗しました ({}): {}", path.display(), e)),
    }
}

/// 実起動用の DB 実体パスを確定する。
/// リンク先未作成のシンボリックリンク・非通常ファイル・ハードリンク（Unix）を拒否し、
/// 安全検査・プロセス間排他・SQLite で共有できる正規化済み実体パスを返す。
pub fn resolve_runtime_db_path(
    db_path: &Path,
    create_missing_parent: bool,
) -> Result<std::path::PathBuf, String> {
    if let Some(reason) = crate::config::unsupported_runtime_db_path_reason(db_path) {
        return Err(reason.to_string());
    }
    if let Some(canonical) = inspect_existing_db_path(db_path)? {
        return Ok(canonical);
    }

    let file_name = db_path
        .file_name()
        .ok_or_else(|| format!("DBパスにファイル名が含まれていません: {}", db_path.display()))?;
    let (parent, parent_exists) = match db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => {
            reject_dangling_or_non_dir_ancestors(p)?;
            if create_missing_parent {
                ensure_dir_for_app(p, "DB")
                    .map_err(|e| format!("DB親ディレクトリの準備に失敗しました ({}): {}", p.display(), e))?;
                let canon = std::fs::canonicalize(p)
                    .map_err(|e| format!("DB親ディレクトリの正規化に失敗しました ({}): {}", p.display(), e))?;
                (crate::config::normalize_verbatim_prefix(canon), true)
            } else if p.try_exists().map_err(|e| {
                format!("DB親ディレクトリの確認に失敗しました ({}): {}", p.display(), e)
            })? {
                let canon = std::fs::canonicalize(p)
                    .map_err(|e| format!("DB親ディレクトリの正規化に失敗しました ({}): {}", p.display(), e))?;
                (crate::config::normalize_verbatim_prefix(canon), true)
            } else {
                (crate::config::resolve_normalized_path(p), false)
            }
        }
        None => {
            let cwd = std::env::current_dir()
                .map_err(|e| format!("カレントディレクトリの取得に失敗しました: {}", e))?;
            let canon = std::fs::canonicalize(&cwd)
                .map_err(|e| format!("カレントディレクトリの正規化に失敗しました ({}): {}", cwd.display(), e))?;
            (crate::config::normalize_verbatim_prefix(canon), true)
        }
    };
    let candidate = parent.join(file_name);
    // 親ディレクトリが実在・確定している場合のみ既存ファイル・シンボリックリンク・種別を再検査する
    // （親未作成時の仮候補を実在ファイルとして誤検査しない）
    if parent_exists {
        if let Some(canonical) = inspect_existing_db_path(&candidate)? {
            return Ok(canonical);
        }
    }
    Ok(candidate)
}

/// 親ディレクトリを作成せずに DB 実体パスが一意に確定できる場合のみ正規化パスを返す。
/// 親が未作成かつ `..` を含む場合は、途中のリンク展開により仮候補と確定実体が異なり得るため `Ok(None)` を返し、
/// 親作成・確定後の安全検査（DB オープン前）へ委ねる。
pub fn resolve_runtime_db_path_for_preflight(
    db_path: &Path,
) -> Result<Option<std::path::PathBuf>, String> {
    if let Some(reason) = crate::config::unsupported_runtime_db_path_reason(db_path) {
        return Err(reason.to_string());
    }
    if let Some(canonical) = inspect_existing_db_path(db_path)? {
        return Ok(Some(canonical));
    }
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        reject_dangling_or_non_dir_ancestors(parent)?;
        let parent_exists = parent.try_exists().map_err(|e| {
            format!(
                "DB親ディレクトリの確認に失敗しました ({}): {}",
                parent.display(),
                e
            )
        })?;
        if !parent_exists
            && parent
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Ok(None);
        }
    }
    resolve_runtime_db_path(db_path, false).map(Some)
}

/// 実起動用の DB 実体パスを確定し、`ResolvedDbPath` として返す
pub fn resolve_runtime_db_path_checked(
    db_path: &Path,
    create_missing_parent: bool,
) -> Result<ResolvedDbPath, String> {
    resolve_runtime_db_path(db_path, create_missing_parent).map(ResolvedDbPath)
}

/// 既存ロックファイルを上書きせず、未作成時のみ識別子書き込み済み一時ファイルから `hard_link` で原子的に公開して開く
fn open_or_publish_db_lock_file(lock_dir: &Path, lock_path: &Path) -> Result<std::fs::File, String> {
    use rand::Rng;
    use std::io::Write;

    match std::fs::symlink_metadata(lock_path) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return Err(format!(
                    "DB排他ロックパスに通常ファイル以外が存在するため変更せず起動を中止しました: {}",
                    lock_path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // 作成中断で空の lock_path が残らないよう、一時ファイルへ識別子を書き切ってから hard_link で公開する（既存ファイルは絶対に上書きしない）
            let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
            let nonce: u32 = rand::thread_rng().gen();
            let tmp_path = lock_dir.join(format!(
                ".db-lock.tmp.{}.{}.{:08x}",
                std::process::id(),
                nanos,
                nonce
            ));
            let mut create_opts = std::fs::OpenOptions::new();
            create_opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                create_opts.mode(0o600);
            }
            let mut tmp_file = create_opts.open(&tmp_path).map_err(|ce| {
                format!(
                    "DB排他ロック一時ファイルを作成できませんでした ({}): {}",
                    tmp_path.display(),
                    ce
                )
            })?;
            let write_res = tmp_file
                .write_all(DB_LOCK_MAGIC)
                .and_then(|_| tmp_file.sync_all());
            drop(tmp_file);
            if let Err(we) = write_res {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!(
                    "DB排他ロック識別子の書き込みに失敗しました ({}): {}",
                    tmp_path.display(),
                    we
                ));
            }
            let link_res = std::fs::hard_link(&tmp_path, lock_path);
            let _ = std::fs::remove_file(&tmp_path);
            match link_res {
                Ok(()) => {}
                Err(le) if le.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(le) => {
                    return Err(format!(
                        "DB排他ロックファイルを安全に作成できませんでした ({}): {}",
                        lock_path.display(),
                        le
                    ));
                }
            }
            let meta = std::fs::symlink_metadata(lock_path).map_err(|me| {
                format!(
                    "DB排他ロックファイルの種別確認に失敗しました ({}): {}",
                    lock_path.display(),
                    me
                )
            })?;
            if !meta.file_type().is_file() {
                return Err(format!(
                    "DB排他ロックパスに通常ファイル以外が存在するため変更せず起動を中止しました: {}",
                    lock_path.display()
                ));
            }
        }
        Err(e) => {
            return Err(format!(
                "DB排他ロックファイルの種別確認に失敗しました ({}): {}",
                lock_path.display(),
                e
            ));
        }
    }

    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|oe| {
            format!(
                "DB排他ロックファイルを開けませんでした ({}): {}",
                lock_path.display(),
                oe
            )
        })
}

/// 同一DBに対するプロセス間排他ロックを取得する（`:memory:` は対象外で `Ok(None)` を返す）
#[cfg(test)]
pub fn acquire_db_process_lock(db_path: &Path) -> Result<Option<DbProcessLock>, String> {
    if db_path == Path::new(":memory:") {
        return Ok(None);
    }
    let resolved = resolve_runtime_db_path_checked(db_path, true)?;
    acquire_db_process_lock_resolved(&resolved).map(Some)
}

/// 確定済みの DB 実体パスに対するプロセス間排他ロックを取得する
pub fn acquire_db_process_lock_resolved(resolved_db: &ResolvedDbPath) -> Result<DbProcessLock, String> {
    use std::io::{Read, Seek, SeekFrom};

    let canonical_db = resolved_db.as_path();
    let (lock_dir, lock_path) = db_process_lock_path(canonical_db)?;

    match std::fs::symlink_metadata(&lock_dir) {
        Ok(meta) if !meta.file_type().is_dir() => {
            return Err(format!(
                "DB排他ロック専用ディレクトリパスにディレクトリ以外が存在するため起動を中止しました: {}",
                lock_dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            ensure_dir_for_app(&lock_dir, "DB排他ロック").map_err(|ce| {
                format!(
                    "DB排他ロック専用ディレクトリの作成に失敗しました ({}): {}",
                    lock_dir.display(),
                    ce
                )
            })?;
        }
        Err(e) => {
            return Err(format!(
                "DB排他ロック専用ディレクトリの確認に失敗しました ({}): {}",
                lock_dir.display(),
                e
            ));
        }
    }

    let mut file = open_or_publish_db_lock_file(&lock_dir, &lock_path)?;
    match file.try_lock() {
        Ok(()) => {
            let mut buf = Vec::with_capacity(DB_LOCK_MAGIC.len() + 1);
            file.seek(SeekFrom::Start(0))
                .and_then(|_| {
                    std::io::Read::by_ref(&mut file)
                        .take((DB_LOCK_MAGIC.len() + 1) as u64)
                        .read_to_end(&mut buf)
                })
                .map_err(|e| {
                    format!(
                        "DB排他ロックファイルの読み込みに失敗しました ({}): {}",
                        lock_path.display(),
                        e
                    )
                })?;
            // 識別子が一致しない既存ファイルは空（0バイト）であっても一切変更せず拒否する
            if buf.as_slice() != DB_LOCK_MAGIC {
                return Err(format!(
                    "DB排他ロックパスに識別子のない用途不明の既存ファイルが存在するため変更せず起動を中止しました: {}",
                    lock_path.display()
                ));
            }
            let legacy_compat_file = try_acquire_legacy_compat_lock(canonical_db)?;
            Ok(DbProcessLock {
                _file: file,
                _legacy_compat_file: legacy_compat_file,
            })
        }
        Err(std::fs::TryLockError::WouldBlock) => Err(format!(
            "同一DB ({}) は既に別プロセスで起動中のため起動を中止しました（ロックファイル: {}）",
            canonical_db.display(),
            lock_path.display()
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(format!(
            "DB排他ロックの取得に失敗しました ({}): {}",
            lock_path.display(),
            e
        )),
    }
}

/// SQLite 接続プールを初期化し、WAL モード・同期モード・auto_vacuum=INCREMENTAL およびスキーマを作成する
#[cfg(test)]
pub async fn init_db_with_synchronous(
    db_path: &Path,
    full_sync: bool,
) -> Result<(SqlitePool, std::sync::Arc<tokio::sync::Notify>), sqlx::Error> {
    let resolved = resolve_runtime_db_path_checked(db_path, true).map_err(sqlx::Error::Protocol)?;
    init_db_with_synchronous_resolved_inner(&resolved, full_sync, false).await
}

/// 確定済みの DB 実体パスを共有して SQLite 接続プールを初期化する（実起動用: WAL 切替・移行前に必須シーズン情報の欠損を検査する）
pub async fn init_db_with_synchronous_resolved(
    resolved_db: &ResolvedDbPath,
    full_sync: bool,
) -> Result<(SqlitePool, std::sync::Arc<tokio::sync::Notify>), sqlx::Error> {
    init_db_with_synchronous_resolved_inner(resolved_db, full_sync, true).await
}

async fn init_db_with_synchronous_resolved_inner(
    resolved_db: &ResolvedDbPath,
    full_sync: bool,
    require_season_id_preflight: bool,
) -> Result<(SqlitePool, std::sync::Arc<tokio::sync::Notify>), sqlx::Error> {
    let canonical_db = resolved_db.as_path();
    if canonical_db.try_exists().map_err(sqlx::Error::Io)? {
        // WAL への切替だけでもDBヘッダーが変わるため、未対応のDBや必須シーズン情報欠損DBは接続プール作成前に拒否する。
        let opts = SqliteConnectOptions::new().filename(canonical_db).read_only(true);
        let mut conn = SqliteConnection::connect_with(&opts).await?;
        let result =
            schema::preflight_existing_db_readonly(&mut conn, require_season_id_preflight).await;
        conn.close().await?;
        result?;
    } else if let Some(parent) = canonical_db.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_dir_for_app(parent, "DB").map_err(sqlx::Error::Io)?;
        }
    }

    let sync_mode = if full_sync {
        SqliteSynchronous::Full
    } else {
        SqliteSynchronous::Normal
    };
    let opts = SqliteConnectOptions::new()
        .filename(canonical_db)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(sync_mode)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(12))
        .pragma("cache_size", "-8000")
        .pragma("wal_autocheckpoint", "0")
        .pragma("journal_size_limit", "67108864")
        .pragma("temp_store", "MEMORY")
        .pragma("mmap_size", "134217728");

    // 全接続を通じて512回の書き込みごとに通知する。フック内ではSQLを実行しない。
    let checkpoint = std::sync::Arc::new(tokio::sync::Notify::new());
    let notify = checkpoint.clone();
    let writes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pool = SqlitePoolOptions::new()
        .max_connections(32)
        .after_connect(move |conn, _| {
            let notify = notify.clone();
            let writes = writes.clone();
            Box::pin(async move {
                conn.lock_handle().await?.set_commit_hook(move || {
                    if writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 512 == 511 {
                        notify.notify_one();
                    }
                    true
                });
                Ok(())
            })
        })
        .connect_with(opts)
        .await?;

    {
        let mut conn = pool.acquire().await?;
        if schema::is_empty_db(&mut conn).await? {
            // WAL 初期化でページが確保済みの空DBでも設定を反映する。
            sqlx::query("PRAGMA auto_vacuum = INCREMENTAL").execute(&mut *conn).await?;
            sqlx::query("VACUUM").execute(&mut *conn).await?;
        }
    }
    create_schema(&pool).await?;
    restrict_sqlite_file_permissions(&canonical_db);
    Ok((pool, checkpoint))
}

/// アプリ用にディレクトリを準備する。
/// 既存ディレクトリの権限は書き換えず（Unix で他ユーザーアクセス可なら警告）、新規作成したディレクトリのみ 0700 を設定する。
pub(crate) fn ensure_dir_for_app(dir: &Path, label: &str) -> std::io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    if dir.try_exists()? {
        warn_if_existing_dir_world_accessible(dir, label);
        return Ok(());
    }
    let mut missing = Vec::new();
    let mut cur = dir;
    while !cur.as_os_str().is_empty() && !cur.try_exists()? {
        missing.push(cur.to_path_buf());
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => break,
        }
    }
    for to_create in missing.into_iter().rev() {
        match std::fs::create_dir(&to_create) {
            Ok(()) => restrict_dir_permissions_0700(&to_create),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // 並行作成された既存ディレクトリは権限を上書きしない
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn warn_if_existing_dir_world_accessible(_path: &Path, _label: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(_path) {
            let mode = meta.permissions().mode() & 0o777;
            if (mode & 0o007) != 0 {
                tracing::warn!(
                    "既存の{}ディレクトリ ({}) の権限が {:04o} で他ユーザーからアクセス可能です。既存ディレクトリの権限は変更しないため、必要に応じて運用側で見直してください",
                    _label,
                    _path.display(),
                    mode
                );
            }
        }
    }
}

/// Unix 環境でディレクトリ権限を所有者専用 (0700) に制限する（非 Unix では何もしない）
pub(crate) fn restrict_dir_permissions_0700(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(_path, std::fs::Permissions::from_mode(0o700)) {
            tracing::warn!(
                "ディレクトリ権限 (0700) の設定に失敗しました ({}): {}",
                _path.display(),
                e
            );
        }
    }
}

/// Unix 環境でファイル権限を所有者専用 (0600) に厳格制限し、失敗時はエラーを返す。
///
/// 非 Unix 環境（Windows 等）では POSIX モードビット (`0600`) が存在しないため権限変更は行わず、
/// ファイルの存在確認のみ行って `Ok(())` を返す（アクセス制御は配置先ディレクトリおよび OS の ACL 設定に依存する）。
pub(crate) fn restrict_file_permissions_0600_strict(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            format!(
                "ファイル権限 (0600) の設定に失敗しました ({}): {}",
                path.display(),
                e
            )
        })
    }
    #[cfg(not(unix))]
    {
        // 非 Unix 環境では POSIX 0600 は非対応のため、対象ファイルの存在確認のみを行う（ACL は OS / 配置先ディレクトリ設定に委ねる）
        std::fs::metadata(path).map_err(|e| {
            format!(
                "ファイル属性の確認に失敗しました ({}): {}",
                path.display(),
                e
            )
        })?;
        Ok(())
    }
}

/// Unix 環境でファイル権限を所有者専用 (0600) に制限する（ベストエフォート・失敗時は警告のみ。非 Unix では ACL 依存）
pub(crate) fn restrict_file_permissions_0600(path: &Path) {
    if let Err(e) = restrict_file_permissions_0600_strict(path) {
        tracing::warn!("{}", e);
    }
}

fn restrict_sqlite_file_permissions(db_path: &Path) {
    restrict_file_permissions_0600(db_path);
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_path = std::path::PathBuf::from(wal);
    if wal_path.exists() {
        restrict_file_permissions_0600(&wal_path);
    }
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let shm_path = std::path::PathBuf::from(shm);
    if shm_path.exists() {
        restrict_file_permissions_0600(&shm_path);
    }
}

/// SQLite 接続プールを初期化し、WAL モード・NORMAL 同期・auto_vacuum=INCREMENTAL およびスキーマを作成する
#[cfg(test)]
pub async fn init_db(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    Ok(init_db_with_synchronous(db_path, false).await?.0)
}

/// WAL 切り替え前の起動検査用に、最初から DELETE モードでファイル DB を作る。
#[cfg(test)]
pub async fn init_delete_journal_db(db_path: &Path) -> Result<SqlitePool, sqlx::Error> {
    let opts = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Delete);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?;
    create_schema(&pool).await?;
    Ok(pool)
}

/// インメモリ SQLite（ユニット・統合テスト用）を初期化
#[cfg(test)]
pub async fn init_memory_db() -> Result<SqlitePool, sqlx::Error> {
    let opts = SqliteConnectOptions::new()
        .filename(":memory:")
        .create_if_missing(true)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(opts)
        .await?;
    create_schema(&pool).await?;
    Ok(pool)
}

/// 書き込み競合（SQLITE_BUSY）を防ぐため BEGIN IMMEDIATE でトランザクションを開始する
pub async fn begin_immediate(
    pool: &SqlitePool,
) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, sqlx::Error> {
    pool.begin_with("BEGIN IMMEDIATE").await
}

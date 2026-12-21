//! バックアップ一覧取得・世代ローテーション・確認済みタイムスタンプ解決。

use super::identity::*;
use super::lock::*;
use super::protected_state::*;
use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::sync::watch;

pub(super) fn is_legacy_untagged_backup_filename(name: &str) -> bool {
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

pub(super) fn legacy_v1_namespace_tag(owner_id: &str, db_path: &Path) -> String {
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
pub(super) fn extract_backup_sort_key(filename: &str) -> (&str, u32, &str) {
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

pub(super) fn is_seiryokuzu_backup_filename(name: &str) -> bool {
    backup_filename_stamp(name).is_some()
}

/// 一覧の受理と並び順で同じ形式を使う。世代整理の所有元判定は別途行う。
pub(super) fn backup_filename_stamp(name: &str) -> Option<&str> {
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

pub(super) fn list_backups_matching(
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
pub(super) fn rotate_backups_for_tag_unlocked(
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

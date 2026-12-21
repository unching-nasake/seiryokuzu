//! バックアップの所有者 ID・デプロイ ID・名前空間タグ・ファイル名検証。

use super::list_rotate::is_seiryokuzu_backup_filename;
use super::lock::acquire_file_lock_bounded;
use super::protected_state::{durable_rename, sync_file_path};
use super::*;
use rand::Rng;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

pub(super) fn is_valid_backup_owner_id(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn deploy_id_file_path(db_path: &Path) -> Option<PathBuf> {
    if db_path == Path::new(":memory:") {
        return None;
    }
    let parent = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Some(parent.join(DEPLOY_ID_FILENAME))
}

pub(super) fn generate_hex_id_12() -> String {
    let bytes: [u8; 6] = rand::thread_rng().gen();
    let mut generated = String::with_capacity(12);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut generated, "{byte:02x}");
    }
    generated
}

pub(super) fn read_deploy_id_file(id_path: &Path) -> Result<Option<String>, String> {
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

pub(super) fn acquire_deploy_id_lock_with_timeout(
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

pub(super) fn acquire_deploy_id_lock_with_shutdown(
    parent: &Path,
    shutdown_rx: Option<&watch::Receiver<bool>>,
) -> Result<std::fs::File, String> {
    acquire_deploy_id_lock_with_timeout(parent, DEFAULT_BACKUP_LOCK_TIMEOUT, shutdown_rx)
}

pub(super) fn try_acquire_deploy_id_lock(parent: &Path) -> Result<Option<std::fs::File>, String> {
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
pub(super) fn try_load_deploy_id(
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
pub(super) fn try_resolve_backup_namespace_tag(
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

pub(super) fn is_valid_backup_stamp(stamp: &str) -> bool {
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

pub(super) fn is_owned_backup_filename(name: &str, owner_tag: &str) -> bool {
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

pub(super) fn is_any_seiryokuzu_backup_or_temp_filename(name: &str) -> bool {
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

pub(super) fn normalized_path_identity(path: &Path) -> String {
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

pub(in crate::db) fn compute_scope_id_from_deploy_id(deploy_id: &str, db_path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let identity = format!("{}\0{}", deploy_id, normalized_path_identity(db_path));
    let digest = Sha256::digest(identity.as_bytes());
    hex::encode(&digest[..8])
}

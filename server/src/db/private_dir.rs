use std::path::{Component, Path, PathBuf};

pub(super) fn normalize_path_for_identity(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
            let name = path.file_name();
            match (parent, name) {
                (Some(p), Some(n)) => std::fs::canonicalize(p).map(|cp| cp.join(n)),
                _ => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "")),
            }
        })
        .unwrap_or_else(|_| {
            let abs = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(path))
                    .unwrap_or_else(|_| path.to_path_buf())
            };
            let mut normalized = PathBuf::new();
            for comp in abs.components() {
                match comp {
                    Component::CurDir => {}
                    Component::ParentDir => {
                        normalized.pop();
                    }
                    other => normalized.push(other.as_os_str()),
                }
            }
            normalized
        });
    let s = resolved.to_string_lossy();
    #[cfg(windows)]
    {
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        stripped.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

pub(super) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    normalize_path_for_identity(a) == normalize_path_for_identity(b)
}

#[cfg(test)]
fn injected_access_denied_paths() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static PATHS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    PATHS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

#[cfg(test)]
pub(crate) struct AccessDeniedPathGuard {
    key: String,
}

#[cfg(test)]
impl AccessDeniedPathGuard {
    pub(crate) fn inject(path: &Path) -> Self {
        let key = normalize_path_for_identity(path);
        injected_access_denied_paths()
            .lock()
            .unwrap()
            .insert(key.clone());
        Self { key }
    }
}

#[cfg(test)]
impl Drop for AccessDeniedPathGuard {
    fn drop(&mut self) {
        injected_access_denied_paths()
            .lock()
            .unwrap()
            .remove(&self.key);
    }
}

/// 真の不存在 (`Ok(false)`) とアクセス拒否等の I/O エラー (`Err`) を区別する存在確認。
pub(super) fn path_try_exists(path: &Path) -> std::io::Result<bool> {
    #[cfg(test)]
    {
        let key = normalize_path_for_identity(path);
        if injected_access_denied_paths().lock().unwrap().contains(&key) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("テスト注入によるアクセス拒否 ({})", path.display()),
            ));
        }
    }
    path.try_exists()
}

#[cfg(test)]
static FAIL_DIR_SYNC_DIRS: std::sync::OnceLock<
    parking_lot::Mutex<std::collections::HashMap<PathBuf, usize>>,
> = std::sync::OnceLock::new();

/// テスト用: 指定ディレクトリに対する `nth_call` 回目（0始まり）の `sync_dir` を失敗させる
#[cfg(test)]
pub fn inject_dir_sync_failure_on_nth_call(dir: &Path, nth_call: usize) {
    FAIL_DIR_SYNC_DIRS
        .get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .insert(dir.to_path_buf(), nth_call);
}

#[cfg(test)]
pub(super) fn check_injected_dir_sync_failure(dir: &Path) -> bool {
    let Some(map) = FAIL_DIR_SYNC_DIRS.get() else {
        return false;
    };
    let mut guard = map.lock();
    let Some(remaining) = guard.get_mut(dir) else {
        return false;
    };
    if *remaining == 0 {
        guard.remove(dir);
        true
    } else {
        *remaining -= 1;
        false
    }
}

/// Windows の Win32 API 向けに絶対・拡張パス形式 (`\\?\...` / `\\?\UNC\...`) の NUL 終端 UTF-16 を生成する
#[cfg(windows)]
fn to_windows_extended_wide(path: &Path) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let abs = std::path::absolute(path)?;
    let raw = abs.as_os_str().to_string_lossy();
    let extended = if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") {
        raw.into_owned()
    } else if let Some(unc_rest) = raw.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{}", unc_rest.replace('/', r"\"))
    } else {
        format!(r"\\?\{}", raw.replace('/', r"\"))
    };
    let mut wide: Vec<u16> = std::ffi::OsStr::new(&extended).encode_wide().collect();
    wide.push(0);
    Ok(wide)
}

/// Windows の MoveFileExW へ MOVEFILE_WRITE_THROUGH を指定し、リネームのメタデータ更新をディスクへ永続化する
#[cfg(windows)]
pub(super) fn windows_move_file_ex_write_through(
    src: &Path,
    dst: &Path,
    replace_existing: bool,
) -> std::io::Result<()> {
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }
    let src_w = to_windows_extended_wide(src)?;
    let dst_w = to_windows_extended_wide(dst)?;
    let flags = MOVEFILE_WRITE_THROUGH
        | if replace_existing {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), flags) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// 親ディレクトリのメタデータ更新を永続化する（Unix は実 fsync(dir_fd)。Windows では別ファイルのプローブを使わず、
/// 対象ファイル自身の MOVEFILE_WRITE_THROUGH と FlushFileBuffers で永続化を確立する）
pub(super) fn sync_dir_durable(dir: &Path) -> Result<(), String> {
    #[cfg(test)]
    if check_injected_dir_sync_failure(dir) {
        return Err(format!(
            "テスト注入による親ディレクトリ同期失敗 ({})",
            dir.display()
        ));
    }
    #[cfg(unix)]
    {
        let d = std::fs::File::open(dir)
            .map_err(|e| format!("親ディレクトリ同期用オープン失敗 ({}): {e}", dir.display()))?;
        d.sync_all()
            .map_err(|e| format!("親ディレクトリの永続化(fsync)失敗 ({}): {e}", dir.display()))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(format!(
            "対象 OS でディレクトリの永続化確認が未対応のため処理を中止しました ({})",
            dir.display()
        ))
    }
}

pub(crate) const UNSYNCED_DIR_MARKER: &str = ".seiryokuzu_unsynced_dir";
const UNSYNCED_DIR_MARKER_MAGIC: &str = "seiryokuzu_unsynced_dir_v1";
const UNSYNCED_DIR_MARKER_MAX_BYTES: u64 = 4096;

pub(crate) fn format_unsynced_dir_marker_content(target_dir: &Path) -> String {
    format!(
        "{UNSYNCED_DIR_MARKER_MAGIC}\ntarget={}\n",
        normalize_path_for_identity(target_dir)
    )
}

#[cfg(test)]
fn injected_marker_write_failure_paths(
) -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static PATHS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    PATHS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

#[cfg(test)]
pub(crate) fn inject_next_marker_write_failure(target_dir: &Path) {
    let key = normalize_path_for_identity(target_dir);
    injected_marker_write_failure_paths()
        .lock()
        .unwrap()
        .insert(key);
}

#[cfg(test)]
pub(crate) fn check_injected_marker_write_failure(target_dir: &Path) -> bool {
    let key = normalize_path_for_identity(target_dir);
    injected_marker_write_failure_paths()
        .lock()
        .unwrap()
        .remove(&key)
}

enum UnsyncedMarkerInspection {
    Absent,
    Verified,
    /// 旧版が作成した空の未同期マーカーの可能性がある 0 バイトファイル（出所不明のため自動削除しない）
    LegacyEmptyMarker(String),
    Collision(String),
}

pub(super) struct UnsyncedAncestorsCheck {
    pub(super) verified_unsynced: Vec<PathBuf>,
    pub(super) legacy_empty_warning: Option<String>,
}

pub(crate) enum DirDurabilityStatus {
    Confirmed,
    /// Unix では未同期階層を同期またはエラーで終了するため構築されないが、呼び出し元の共通分岐で参照する
    #[cfg_attr(unix, allow(dead_code))]
    Unconfirmed { reason: String },
}

/// 既存の空ディレクトリを含め、公開先を一切置換せずに一時ディレクトリを最終名へ原子的に公開する。
/// 競合時は `AlreadyExists` 相当のエラーを返し、運用側が作成した保存先の所有者・権限・ACL を変更しない。
pub(crate) fn rename_dir_noreplace(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const AT_FDCWD: i32 = -100;
        const RENAME_NOREPLACE: u32 = 1;
        extern "C" {
            fn renameat2(
                olddirfd: i32,
                oldpath: *const std::ffi::c_char,
                newdirfd: i32,
                newpath: *const std::ffi::c_char,
                flags: u32,
            ) -> i32;
        }
        let c_src = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "一時ディレクトリパスに NUL バイトが含まれています",
            )
        })?;
        let c_dst = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "公開先ディレクトリパスに NUL バイトが含まれています",
            )
        })?;
        let rc = unsafe {
            renameat2(
                AT_FDCWD,
                c_src.as_ptr(),
                AT_FDCWD,
                c_dst.as_ptr(),
                RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const RENAME_EXCL: u32 = 0x0000_0004;
        extern "C" {
            fn renamex_np(
                from: *const std::ffi::c_char,
                to: *const std::ffi::c_char,
                flags: u32,
            ) -> i32;
        }
        let c_src = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "一時ディレクトリパスに NUL バイトが含まれています",
            )
        })?;
        let c_dst = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "公開先ディレクトリパスに NUL バイトが含まれています",
            )
        })?;
        let rc = unsafe { renamex_np(c_src.as_ptr(), c_dst.as_ptr(), RENAME_EXCL) };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    {
        // 非 Linux/macOS の Unix では rename(2) が既存空ディレクトリを置換し得るため使用せず拒否する
        let _ = (src, dst);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "この Unix 環境では既存ディレクトリ非置換リネームが未対応です",
        ))
    }
    #[cfg(windows)]
    {
        // Rust の std::fs::rename は Windows 11 で POSIX セマンティクスにより空ディレクトリを置換し得るため、
        // MOVEFILE_REPLACE_EXISTING なしの MoveFileExW で既存ディレクトリ非置換リネームを行う
        windows_move_file_ex_write_through(src, dst, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dst);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "この OS では既存ディレクトリ非置換リネームが未対応です",
        ))
    }
}

fn create_dir_all_private_inner(path: &Path, mark_unsynced: bool) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} はディレクトリではありません", path.display()),
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all_private_inner(parent, mark_unsynced)?;
        }
    }
    #[allow(unused_mut)]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if !mark_unsynced {
        return match builder.create(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = std::fs::metadata(path)?;
                if meta.is_dir() {
                    Ok(())
                } else {
                    Err(e)
                }
            }
            Err(e) => Err(e),
        };
    }

    // 未確認の階層がマーカーなしで既設扱いされないよう、同じ親ディレクトリ内の一時ディレクトリに
    // 作成元・対象検証可能なマーカーを書き込んで同期してから最終名へ公開する。
    let staging_parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let staging_path = staging_parent.join(format!(
        ".seiryokuzu_dir_tmp.{}.{}",
        std::process::id(),
        rand::random::<u32>()
    ));
    builder.create(&staging_path)?;

    let prep_res: std::io::Result<()> = (|| {
        #[cfg(test)]
        if check_injected_marker_write_failure(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!(
                    "テスト注入による未同期マーカー作成・同期失敗 ({})",
                    path.display()
                ),
            ));
        }
        let marker_path = staging_path.join(UNSYNCED_DIR_MARKER);
        let marker_content = format_unsynced_dir_marker_content(path);
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        let mut file = opts.open(&marker_path)?;
        file.write_all(marker_content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            let dir_file = std::fs::File::open(&staging_path)?;
            dir_file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(e) = prep_res {
        let _ = std::fs::remove_dir_all(&staging_path);
        return Err(e);
    }

    // 公開直前に別処理が作成した空ディレクトリを置換しないよう非置換リネームで公開する。
    // 競合時は一時ディレクトリを破棄し、既存の保存先がディレクトリであることだけを再確認する（所有者・権限・ACLは変更しない）。
    match rename_dir_noreplace(&staging_path, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging_path);
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_dir() => Ok(()),
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} はディレクトリではありません", path.display()),
                )),
                Err(_) => Err(e),
            }
        }
    }
}

fn ensure_private_dir_inner(path: &Path, mark_unsynced: bool) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    match std::fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("{} はディレクトリではありません", path.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = meta.permissions().mode() & 0o777;
                if mode & 0o077 != 0 {
                    tracing::warn!(
                        "既存ディレクトリ ({}) の権限 ({:04o}) は変更せず維持します（所有者専用 0700 を推奨します）",
                        path.display(),
                        mode
                    );
                }
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            create_dir_all_private_inner(path, mark_unsynced)
        }
        Err(e) => Err(e),
    }
}

/// 専用ディレクトリを確保し、アプリが新規作成した各階層に永続的な未同期マーカーを配置する。
pub(crate) fn ensure_private_dir_marking_unsynced(path: &Path) -> std::io::Result<()> {
    ensure_private_dir_inner(path, true)
}

/// 専用ディレクトリを確保する。新規作成するディレクトリのみ作成時に 0700 で保護し、
/// 既存ディレクトリの権限は変更せず、広すぎる権限（group/other）があれば警告で診断する。
#[cfg(test)]
pub(crate) fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    ensure_private_dir_inner(path, false)
}

/// 指定ディレクトリ内の `.seiryokuzu_unsynced_dir` が本アプリの作成した該当ディレクトリ宛マーカーかを検証する。
/// 稼働 DB ファイルや由来不明・別ディレクトリ宛の同名ファイルとは衝突として扱い、決して削除しない。
fn inspect_unsynced_dir_marker(
    dir: &Path,
    target_path: &Path,
    active_db_path: Option<&Path>,
) -> Result<UnsyncedMarkerInspection, String> {
    let marker = dir.join(UNSYNCED_DIR_MARKER);
    match path_try_exists(&marker) {
        Ok(false) => return Ok(UnsyncedMarkerInspection::Absent),
        Ok(true) => {}
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && dir != target_path => {
            // 運用側が事前作成した上位ディレクトリに不要なアクセス権を要求しない
            return Ok(UnsyncedMarkerInspection::Absent);
        }
        Err(e) => {
            return Err(format!(
                "保存先ディレクトリの未同期マーカー確認に失敗しました ({}): {e}",
                marker.display()
            ));
        }
    }

    if active_db_path.is_some_and(|db| paths_refer_to_same_file(&marker, db)) {
        return Ok(UnsyncedMarkerInspection::Collision(format!(
            "稼働中の DB ファイル ({}) が未同期マーカー名と衝突しているため、削除せず確定・世代整理を中止しました",
            marker.display()
        )));
    }

    let meta = std::fs::symlink_metadata(&marker).map_err(|e| {
        format!(
            "未同期マーカーの属性取得に失敗しました ({}): {e}",
            marker.display()
        )
    })?;
    if !meta.file_type().is_file() || meta.len() > UNSYNCED_DIR_MARKER_MAX_BYTES {
        return Ok(UnsyncedMarkerInspection::Collision(format!(
            "由来不明な同名ファイルまたはディレクトリ ({}) と衝突したため、削除せず確定・世代整理を中止しました",
            marker.display()
        )));
    }
    if meta.len() == 0 {
        return Ok(UnsyncedMarkerInspection::LegacyEmptyMarker(format!(
            "空の未同期マーカー ({}) が残っています（旧版が作成した未同期保存先の可能性があります）。由来を確認できないため自動削除せず、確定扱いと旧世代の自動削除を中止しました。復旧手順: 運用側で事前作成した別の保存先ディレクトリへ切り替えるか、不要と確認できた場合のみ運用側で対処してください",
            marker.display()
        )));
    }

    let raw = std::fs::read_to_string(&marker).map_err(|_| {
        format!(
            "由来不明な同名ファイル ({}) と衝突したため、削除せず確定・世代整理を中止しました",
            marker.display()
        )
    })?;
    let expected = format_unsynced_dir_marker_content(dir);
    if raw == expected {
        Ok(UnsyncedMarkerInspection::Verified)
    } else {
        Ok(UnsyncedMarkerInspection::Collision(format!(
            "作成元または対象ディレクトリが一致しない同名ファイル ({}) と衝突したため、削除せず確定・世代整理を中止しました",
            marker.display()
        )))
    }
}

/// `path` とその祖先のうち、アプリが新規作成してまだ永続化確認が完了していない階層（検証済み `.seiryokuzu_unsynced_dir` マーカーあり）を
/// 上位から下位の順で返す。
/// - マーカーはアプリが新規作成した各ディレクトリ自身の中に置くため、再起動や別プロセスをまたいでも失われない。
/// - 同じ親にある既設の兄弟保存先にはマーカーがないため、未確認の子と既設兄弟を混同しない。
/// - 運用側が事前作成した上位ディレクトリには不要な読み取り権限を要求しない。
/// - 稼働 DB や由来不明な同名ファイルと衝突した場合は削除せずエラーで中止する。
pub(super) fn collect_unsynced_ancestors(
    path: &Path,
    active_db_path: Option<&Path>,
) -> Result<UnsyncedAncestorsCheck, String> {
    let mut unsynced_bottom_up = Vec::new();
    let mut legacy_empty_warning = None;
    let mut cur = Some(path);
    while let Some(p) = cur {
        if p.as_os_str().is_empty() {
            break;
        }
        match inspect_unsynced_dir_marker(p, path, active_db_path)? {
            UnsyncedMarkerInspection::Absent => {}
            UnsyncedMarkerInspection::Verified => unsynced_bottom_up.push(p.to_path_buf()),
            UnsyncedMarkerInspection::LegacyEmptyMarker(msg) => {
                if legacy_empty_warning.is_none() {
                    legacy_empty_warning = Some(msg);
                }
            }
            UnsyncedMarkerInspection::Collision(msg) => return Err(msg),
        }
        let parent = p.parent();
        if parent.is_none() || parent == Some(p) {
            break;
        }
        cur = parent;
    }
    unsynced_bottom_up.reverse();
    Ok(UnsyncedAncestorsCheck {
        verified_unsynced: unsynced_bottom_up,
        legacy_empty_warning,
    })
}

/// 定期自動バックアップを実行する前に、保存先ディレクトリの永続化を確認できる状態かを判定する。
/// Windows で保存先が未作成（アプリ作成が必要）または未同期マーカーが残っている場合は、
/// 未確定コピーを作り続けないようコピー開始前に保留エラー（復旧手順付き）を返す。
pub fn check_backup_dir_durability_before_auto_backup(backup_dir: &Path) -> Result<(), String> {
    if backup_dir.as_os_str().is_empty() {
        return Ok(());
    }
    match path_try_exists(backup_dir) {
        Ok(false) => {
            #[cfg(windows)]
            {
                return Err(format!(
                    "バックアップ保存先 ({}) が未作成のため、Windows では新規作成ディレクトリの永続化を確認できません。未確定コピーの作成を保留します。復旧手順: 運用側で保存先ディレクトリを事前作成するか、事前作成済みの保存先へ切り替えてください",
                    backup_dir.display()
                ));
            }
            #[cfg(not(windows))]
            {
                Ok(())
            }
        }
        Ok(true) => {
            let check = collect_unsynced_ancestors(backup_dir, None)?;
            if let Some(legacy_msg) = check.legacy_empty_warning {
                return Err(legacy_msg);
            }
            #[cfg(windows)]
            if !check.verified_unsynced.is_empty() {
                return Err(format!(
                    "バックアップ保存先 ({}) はアプリが新規作成した未同期階層を含むため、Windows では永続化を確認できません。未確定コピーの作成を保留します。復旧手順: SEIRYOKUZU_BACKUP_DIR を運用側で事前作成した別の保存先へ切り替えて再起動してください",
                    backup_dir.display()
                ));
            }
            #[cfg(not(windows))]
            let _ = check.verified_unsynced;
            Ok(())
        }
        Err(e) => Err(format!(
            "バックアップ保存先 ({}) の確認に失敗しました: {e}",
            backup_dir.display()
        )),
    }
}

/// 保存先ディレクトリ階層を作成し、アプリが新規作成した階層およびその親階層の永続化を確認する。
/// - `Confirmed`: 既設保存先、または新規作成階層の永続化確認が完了済み
/// - `Unconfirmed { reason }`: Windows 等で未同期階層または旧版由来の空マーカーがあり永続化確認できない（コピーは許可しつつ確定扱い・自動削除を止める）
pub(crate) fn ensure_durable_private_dir_for_db(
    path: &Path,
    active_db_path: Option<&Path>,
) -> Result<DirDurabilityStatus, String> {
    if path.as_os_str().is_empty() {
        return Ok(DirDurabilityStatus::Confirmed);
    }
    ensure_private_dir_marking_unsynced(path)
        .map_err(|e| format!("ディレクトリ作成失敗 ({}): {e}", path.display()))?;

    let check = collect_unsynced_ancestors(path, active_db_path)?;
    if let Some(legacy_msg) = check.legacy_empty_warning {
        #[cfg(windows)]
        {
            return Ok(DirDurabilityStatus::Unconfirmed { reason: legacy_msg });
        }
        #[cfg(not(windows))]
        {
            return Err(legacy_msg);
        }
    }
    let unsynced = check.verified_unsynced;
    if unsynced.is_empty() {
        return Ok(DirDurabilityStatus::Confirmed);
    }

    #[cfg(unix)]
    {
        for dir in unsynced {
            let parent = dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            sync_dir_durable(parent)?;
            sync_dir_durable(&dir)?;
            // 削除直前に改めて本アプリ作成・該当ディレクトリ宛かつ非稼働DBであることを再検証してから削除する
            match inspect_unsynced_dir_marker(&dir, path, active_db_path)? {
                UnsyncedMarkerInspection::Verified => {
                    let marker = dir.join(UNSYNCED_DIR_MARKER);
                    if let Err(e) = std::fs::remove_file(&marker) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            return Err(format!(
                                "未同期ディレクトリマーカーの削除に失敗しました ({}): {e}",
                                marker.display()
                            ));
                        }
                    }
                }
                UnsyncedMarkerInspection::Absent => {}
                UnsyncedMarkerInspection::LegacyEmptyMarker(msg)
                | UnsyncedMarkerInspection::Collision(msg) => return Err(msg),
            }
        }
        Ok(DirDurabilityStatus::Confirmed)
    }
    #[cfg(windows)]
    {
        // テスト注入された親・対象ディレクトリ同期失敗があれば即座にエラーで中断する
        for dir in &unsynced {
            #[cfg(test)]
            {
                let parent = dir
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if check_injected_dir_sync_failure(parent) {
                    return Err(format!(
                        "テスト注入による親ディレクトリ同期失敗 ({})",
                        parent.display()
                    ));
                }
                if check_injected_dir_sync_failure(dir) {
                    return Err(format!(
                        "テスト注入による親ディレクトリ同期失敗 ({})",
                        dir.display()
                    ));
                }
            }
            #[cfg(not(test))]
            let _ = dir;
        }
        // Windows NTFS では非特権プロセスから新規作成ディレクトリ階層自身の fsync ができないため、
        // 永続未同期マーカーを残したまま Unconfirmed を返し、再起動・別プロセス後も確定扱い・自動削除を止める
        Ok(DirDurabilityStatus::Unconfirmed {
            reason: "アプリが新規作成した保存先ディレクトリの永続化を確認できない環境のため、バックアップの確定扱いと旧世代の自動削除を中止しました（SEIRYOKUZU_BACKUP_DIR を運用側で事前作成した別の保存先へ切り替えて再起動してください）"
                .to_string(),
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = unsynced;
        Ok(DirDurabilityStatus::Unconfirmed {
            reason: "対象 OS で保存先ディレクトリの永続化確認が未対応のため、バックアップの確定扱いと旧世代の自動削除を中止しました"
                .to_string(),
        })
    }
}

pub(crate) fn ensure_durable_private_dir(path: &Path) -> Result<DirDurabilityStatus, String> {
    ensure_durable_private_dir_for_db(path, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn make_temp_root(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "seiryokuzu_private_dir_{}_{}_{}",
            label,
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn preexisting_dir_is_confirmed_without_marker_and_new_dir_keeps_unsynced_state_across_recheck()
    {
        let root = make_temp_root("new_and_existing");
        let existing = root.join("preexisting");
        std::fs::create_dir(&existing).unwrap();

        // 既設ディレクトリにはマーカーを後付けせず Confirmed を返す
        let status = ensure_durable_private_dir(&existing).unwrap();
        assert!(matches!(status, DirDurabilityStatus::Confirmed));
        assert!(!existing.join(UNSYNCED_DIR_MARKER).exists());
        check_backup_dir_durability_before_auto_backup(&existing).unwrap();

        // 新規階層を作成すると、OS に応じた永続化確認結果になる
        let created = root.join("app_created").join("nested");
        let status_created = ensure_durable_private_dir(&created).unwrap();
        #[cfg(windows)]
        {
            assert!(matches!(
                status_created,
                DirDurabilityStatus::Unconfirmed { .. }
            ));
            // 再起動相当の再確認でも未同期マーカーが残っているため Unconfirmed・保留になる
            assert!(created.join(UNSYNCED_DIR_MARKER).exists());
            assert!(matches!(
                ensure_durable_private_dir(&created).unwrap(),
                DirDurabilityStatus::Unconfirmed { .. }
            ));
            assert!(check_backup_dir_durability_before_auto_backup(&created).is_err());
        }
        #[cfg(unix)]
        {
            assert!(matches!(status_created, DirDurabilityStatus::Confirmed));
            assert!(!created.join(UNSYNCED_DIR_MARKER).exists());
            check_backup_dir_durability_before_auto_backup(&created).unwrap();
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn marker_write_failure_cleans_up_staging_dir_without_exposing_target() {
        let root = make_temp_root("marker_fail");
        let target = root.join("failed_target");
        inject_next_marker_write_failure(&target);

        let err = ensure_private_dir_marking_unsynced(&target).unwrap_err();
        assert!(err.to_string().contains("未同期マーカー作成・同期失敗"));
        assert!(!target.exists());
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty(), "一時ディレクトリが残らないこと");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_private_dir_creation_succeeds_without_leaking_staging_dirs() {
        let root = make_temp_root("concurrent");
        let target = root.join("shared_parent").join("leaf");
        let threads = 6;
        let barrier = Arc::new(Barrier::new(threads));

        let mut handles = Vec::new();
        for _ in 0..threads {
            let b = Arc::clone(&barrier);
            let p = target.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                ensure_private_dir_marking_unsynced(&p)
            }));
        }

        for h in handles {
            h.join().unwrap().expect("同時作成がすべて成功すること");
        }
        assert!(target.is_dir());
        assert!(target.join(UNSYNCED_DIR_MARKER).is_file());
        // 一時ディレクトリが親階層に残っていないこと
        for dir in [&root, &root.join("shared_parent")] {
            for entry in std::fs::read_dir(dir).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().to_string();
                assert!(
                    !name.starts_with(".seiryokuzu_dir_tmp."),
                    "一時ディレクトリが残存: {name}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}

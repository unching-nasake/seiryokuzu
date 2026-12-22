use super::super::backup::TempBackupFileGuard;
use super::super::*;
use crate::board::CHUNK_BYTE_LEN;
use chrono::Utc;

mod backup_basic;
mod cleanup;
mod namespace_and_locks;

// 同じ絶対パスを再利用しつつ、SQLite の関連ファイルを旧 DB ごと隔離する。
async fn replace_live_db_dir(dir: &Path) {
    let archived = dir.with_file_name("archived_data");
    // Windows ではプール終了直後のハンドル解放待ちに限り、退避だけを再試行する。
    #[cfg(windows)]
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while let Err(e) = std::fs::rename(dir, &archived) {
        #[cfg(windows)]
        if matches!(e.raw_os_error(), Some(5 | 32)) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            continue;
        }
        panic!(
            "DB ディレクトリ退避失敗 ({} -> {}): {e}",
            dir.display(),
            archived.display()
        );
    }
    std::fs::create_dir(dir)
        .unwrap_or_else(|e| panic!("DB ディレクトリ再作成失敗 ({}): {e}", dir.display()));
}

async fn init_container_db(path: &Path) -> SqlitePool {
    init_db(path)
        .await
        .unwrap_or_else(|e| panic!("init_db 失敗 ({}): {e}", path.display()))
}

use sqlx::{Connection, SqliteConnection};

const BUNDLED_VERSION: &str = "3.54.1";
const BUNDLED_SOURCE: &str =
    "2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76";

// libsqlite3-sys は bundled より環境変数を優先する。意図しない上書きはビルド時に拒否する。
#[cfg(feature = "sqlite-bundled")]
const _: () = {
    if let Some(value) = option_env!("LIBSQLITE3_SYS_USE_PKG_CONFIG") {
        assert!(matches!(value.as_bytes(), b"0"), "LIBSQLITE3_SYS_USE_PKG_CONFIG overrides bundled SQLite");
    }
};

pub(crate) const LINK_FEATURE: &str = if cfg!(feature = "sqlite-bundled") {
    "sqlite-bundled"
} else {
    "sqlite-unbundled"
};

pub(crate) async fn probe() -> Result<(String, String), sqlx::Error> {
    let mut conn = SqliteConnection::connect("sqlite::memory:").await?;
    let result = sqlx::query_as("SELECT sqlite_version(), sqlite_source_id()")
        .fetch_one(&mut conn)
        .await?;
    conn.close().await?;
    Ok(result)
}

pub(crate) fn supported(version: &str, source: &str) -> bool {
    if cfg!(feature = "sqlite-bundled") {
        return version == BUNDLED_VERSION && source == BUNDLED_SOURCE;
    }
    supported_external(version, source)
}

// https://sqlite.org/wal.html#the_wal_reset_bug が指す公式チェックインだけを例外とする。
// 3.44.6 は libsqlite3-sys 0.40.0 の pkg-config 下限 3.45.3 未満。
pub(crate) fn supported_external(version: &str, source: &str) -> bool {
    if version == "3.50.7" {
        return source == "2026-03-05 01:44:06 c7facf7ac58d2cdac619a2da838c5fd5c5270f52b3458c7881b5a4fca1ca4791";
    }
    let mut parts = version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) => {
            (a, b, c) >= (3, 51, 3) && !source.trim().is_empty()
        }
        _ => false,
    }
}

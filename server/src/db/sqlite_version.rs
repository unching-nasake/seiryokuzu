use sqlx::{Connection, SqliteConnection};

const BUNDLED_VERSION: &str = "3.54.1";
const BUNDLED_SOURCE: &str =
    "2026-10-16 14:45:20 555e07ef33f69a0957d24d8e555b702464a131d6f1607f4c3c1e4551e8e6ca76";

pub(crate) const LINK: &str = if cfg!(feature = "sqlite-bundled") {
    "bundled"
} else {
    "dynamic"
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
    // WAL-reset 修正前の系列は、出典を確認したバックポートを個別に追加するまで許可しない。
    let mut parts = version.split('.').map(str::parse::<u32>);
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c)), None) => {
            (a, b, c) >= (3, 51, 3) && !source.trim().is_empty()
        }
        _ => false,
    }
}

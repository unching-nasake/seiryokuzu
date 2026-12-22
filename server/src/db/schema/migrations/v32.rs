use sqlx::SqliteConnection;

pub(in crate::db::schema) async fn migrate_schema_v32(
    conn: &mut SqliteConnection,
) -> Result<(), sqlx::Error> {
    let cols: Vec<(i64, String, String, i64, Option<String>, i64)> =
        sqlx::query_as("PRAGMA table_info(cession_proposals)")
            .fetch_all(&mut *conn)
            .await?;
    let has_agreed_debt_floor = cols.iter().any(|col| col.1 == "agreed_debt_floor");
    if !has_agreed_debt_floor {
        // 旧要求は NULL（同意負債額不明）として保持し、負債の無条件引き継ぎを防止する
        sqlx::query("ALTER TABLE cession_proposals ADD COLUMN agreed_debt_floor INTEGER")
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

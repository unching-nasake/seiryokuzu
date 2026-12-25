use super::begin_immediate;
use chrono::Utc;
use sqlx::SqlitePool;

const BATCH_LIMIT: i64 = 500;

pub(super) fn expired_session_sql(table: &'static str) -> String {
    format!("SELECT token FROM {table} WHERE expires_at_unix <= ? LIMIT ?")
}

async fn cleanup_expired_session_table(
    pool: &SqlitePool,
    table: &'static str,
    now: i64,
) -> Vec<String> {
    let mut deleted_tokens = Vec::new();
    // テーブル名は呼び出し元の固定リテラルのみ。期限とトークンはバインドする。
    let select_sql = expired_session_sql(table);
    let delete_prefix = format!("DELETE FROM {} WHERE token IN (", table);
    loop {
        let tokens: Vec<String> = match sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(now)
            .bind(BATCH_LIMIT)
            .fetch_all(pool)
            .await
        {
            Ok(list) => list,
            Err(e) => {
                tracing::error!("期限切れ {} 取得に失敗しました: {}", table, e);
                break;
            }
        };
        if tokens.is_empty() {
            break;
        }
        let mut tx = match begin_immediate(pool).await {
            Ok(tx) => tx,
            Err(e) => {
                tracing::error!("期限切れ {} 削除TX開始に失敗しました: {}", table, e);
                break;
            }
        };
        let mut ok = true;
        for chunk in tokens.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(&delete_prefix);
            let mut sep = qb.separated(", ");
            for tok in chunk {
                sep.push_bind(tok);
            }
            sep.push_unseparated(")");
            if let Err(e) = qb.build().execute(&mut *tx).await {
                tracing::error!("期限切れ {} 削除に失敗しました: {}", table, e);
                ok = false;
                break;
            }
        }
        if !ok {
            break;
        }
        if let Err(e) = tx.commit().await {
            tracing::error!("期限切れ {} 削除TXコミットに失敗しました: {}", table, e);
            break;
        }
        let fetched = tokens.len();
        deleted_tokens.extend(tokens);
        if fetched < BATCH_LIMIT as usize {
            break;
        }
    }

    deleted_tokens
}

/// 有効期限切れの一般セッション・管理者セッションをバッチ処理で削除し、削除した一般ユーザートークン一覧を返す
pub async fn cleanup_expired_sessions(pool: &SqlitePool) -> Vec<String> {
    cleanup_expired_sessions_at(pool, Utc::now().timestamp()).await
}

pub(super) async fn cleanup_expired_sessions_at(pool: &SqlitePool, now: i64) -> Vec<String> {
    let expired_user_tokens = cleanup_expired_session_table(pool, "sessions", now).await;
    let _ = cleanup_expired_session_table(pool, "admin_sessions", now).await;
    expired_user_tokens
}

/// 既存トランザクション内で指定テーブルの同時有効セッション数上限を超過した古いセッションを削除し、削除済みトークン一覧を返す
async fn enforce_session_limit_in_tx<'q, T>(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    select_sql: &'static str,
    delete_sql: &'static str,
    owner_key: T,
    max_sessions: i64,
) -> Result<Vec<String>, sqlx::Error>
where
    T: sqlx::Encode<'q, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite> + Send + 'q,
{
    if max_sessions <= 0 {
        return Ok(Vec::new());
    }
    let old_tokens: Vec<String> = sqlx::query_scalar(select_sql)
        .bind(owner_key)
        .bind(max_sessions)
        .fetch_all(&mut **tx)
        .await?;

    for tok in &old_tokens {
        sqlx::query(delete_sql)
            .bind(tok)
            .execute(&mut **tx)
            .await?;
    }
    Ok(old_tokens)
}

#[cfg(test)]
async fn enforce_session_limit_standalone<'q, T>(
    pool: &SqlitePool,
    select_sql: &'static str,
    delete_sql: &'static str,
    owner_key: T,
    max_sessions: i64,
    label: &str,
) -> Vec<String>
where
    T: sqlx::Encode<'q, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite> + Send + 'q,
{
    if max_sessions <= 0 {
        return Vec::new();
    }
    let mut tx = match begin_immediate(pool).await {
        Ok(tx) => tx,
        Err(e) => {
            tracing::error!("{}上限整理TX開始に失敗しました: {}", label, e);
            return Vec::new();
        }
    };
    let old_tokens = match enforce_session_limit_in_tx(
        &mut tx,
        select_sql,
        delete_sql,
        owner_key,
        max_sessions,
    )
    .await
    {
        Ok(tokens) => tokens,
        Err(e) => {
            tracing::error!("{}超過整理に失敗しました: {}", label, e);
            return Vec::new();
        }
    };
    if old_tokens.is_empty() {
        return Vec::new();
    }
    if let Err(e) = tx.commit().await {
        tracing::error!("{}上限整理TXコミットに失敗しました: {}", label, e);
        return Vec::new();
    }
    old_tokens
}

/// 既存トランザクション内で1ユーザーあたりの同時有効セッション数上限を超過した古いセッションを削除し、削除済みトークン一覧を返す
pub async fn enforce_user_session_limit_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user_id: i64,
    max_sessions: i64,
) -> Result<Vec<String>, sqlx::Error> {
    enforce_session_limit_in_tx(
        tx,
        "SELECT token FROM sessions WHERE user_id = ? ORDER BY rowid DESC LIMIT -1 OFFSET ?",
        "DELETE FROM sessions WHERE token = ?",
        user_id,
        max_sessions,
    )
    .await
}

/// 1ユーザーあたりの同時有効セッション数上限を超過した古いセッションを単一TXで削除し、削除済みトークン一覧を返す
#[cfg(test)]
pub async fn enforce_user_session_limit(
    pool: &SqlitePool,
    user_id: i64,
    max_sessions: i64,
) -> Vec<String> {
    enforce_session_limit_standalone(
        pool,
        "SELECT token FROM sessions WHERE user_id = ? ORDER BY rowid DESC LIMIT -1 OFFSET ?",
        "DELETE FROM sessions WHERE token = ?",
        user_id,
        max_sessions,
        "ユーザーセッション",
    )
    .await
}

/// 既存トランザクション内で管理者IDあたりの同時有効セッション数上限を超過した古いセッションを削除し、削除済みトークン一覧を返す
pub async fn enforce_admin_session_limit_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    admin_id: &str,
    max_sessions: i64,
) -> Result<Vec<String>, sqlx::Error> {
    enforce_session_limit_in_tx(
        tx,
        "SELECT token FROM admin_sessions WHERE admin_id = ? ORDER BY rowid DESC LIMIT -1 OFFSET ?",
        "DELETE FROM admin_sessions WHERE token = ?",
        admin_id,
        max_sessions,
    )
    .await
}

/// 管理者IDあたりの同時有効セッション数上限を超過した古いセッションを単一TXで削除し、削除済みトークン一覧を返す
#[cfg(test)]
pub async fn enforce_admin_session_limit(
    pool: &SqlitePool,
    admin_id: &str,
    max_sessions: i64,
) -> Vec<String> {
    enforce_session_limit_standalone(
        pool,
        "SELECT token FROM admin_sessions WHERE admin_id = ? ORDER BY rowid DESC LIMIT -1 OFFSET ?",
        "DELETE FROM admin_sessions WHERE token = ?",
        admin_id,
        max_sessions,
        "管理者セッション",
    )
    .await
}

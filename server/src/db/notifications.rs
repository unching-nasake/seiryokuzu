use super::{begin_immediate, now_rfc3339};
use sqlx::{Row, SqlitePool};

/// 1カテゴリあたりの通知保持・取得上限件数（war / diplomacy / faction / system 各30件）
pub const MAX_NOTIF_PER_CATEGORY: i64 = 30;
/// 全カテゴリ合計の通知保持・取得上限件数（4カテゴリ × 30件 = 120件）
pub const MAX_NOTIF_TOTAL: usize = (MAX_NOTIF_PER_CATEGORY as usize) * 4;

/// 保存済みの同盟通知も分類できるよう、クライアントの getNotificationCategory と種別・タイトルを揃える。
macro_rules! notif_category_case_sql {
    () => {
        "CASE \
            WHEN kind = 'faction' AND title IN ('同盟招待', '同盟加盟', '同盟脱退', '同盟除名', '同盟解散', '盟主交代', \
                '同盟加盟申請', '同盟加盟申請の結果', '同盟加盟申請の取り下げ', \
                '保護国化の提案', '保護の要請', '保護国提案の却下', '保護国提案の取り下げ', '保護国関係の成立', '保護国関係の解除') THEN 'diplomacy' \
            WHEN kind = 'war' AND title IN ('参戦要請', '防衛参戦要請', '同盟国の防衛', '同盟防衛', '保護国の防衛') THEN 'diplomacy' \
            WHEN kind = 'war' THEN 'war' \
            WHEN kind IN ('ceasefire', 'cession', 'diplomacy') THEN 'diplomacy' \
            WHEN kind IN ('faction', 'join_request') THEN 'faction' \
            ELSE 'system' \
        END"
    };
}
pub(super) use notif_category_case_sql;

/// 永続化対象の新規ユーザー通知レコード
#[derive(Debug, Clone)]
pub struct NewUserNotification {
    pub user_id: i64,
    pub kind: String,
    pub title: String,
    pub message: String,
    pub action_kind: Option<String>,
    pub action_target_id: Option<i64>,
    pub highlight_cells: Option<String>,
    pub is_read: bool,
}

/// DB から取得したユーザー通知レコード
#[derive(Debug, Clone, serde::Serialize)]
pub struct UserNotificationRow {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub message: String,
    pub action_kind: Option<String>,
    pub action_target_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_cells: Option<Vec<[u16; 2]>>,
    pub read: bool,
    pub created_at: String,
}

fn parse_notification_highlight_cells(raw: Option<String>) -> Option<Vec<[u16; 2]>> {
    let text = raw?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Vec<[u16; 2]>>(trimmed)
        .ok()
        .filter(|cells| !cells.is_empty())
}

/// 既存トランザクション内で複数ユーザーの通知を一括挿入し、挿入された `(user_id, notification_id)` を返す
pub async fn insert_user_notifications_returning_ids_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    items: &[NewUserNotification],
) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    let mut deduped: Vec<&NewUserNotification> = Vec::with_capacity(items.len());
    for item in items {
        if item.user_id <= 0 {
            continue;
        }
        let key = (
            item.user_id,
            item.kind.as_str(),
            item.title.as_str(),
            item.message.as_str(),
            item.action_kind.as_deref(),
            item.action_target_id,
            item.highlight_cells.as_deref(),
        );
        if seen.insert(key) {
            deduped.push(item);
        }
    }
    if deduped.is_empty() {
        return Ok(Vec::new());
    }

    let mut unique_uids: Vec<i64> = deduped
        .iter()
        .map(|item| item.user_id)
        .filter(|&uid| uid > 0)
        .collect();
    unique_uids.sort_unstable();
    unique_uids.dedup();
    if unique_uids.is_empty() {
        return Ok(Vec::new());
    }

    let now = now_rfc3339();
    let mut existing_uids: std::collections::HashSet<i64> =
        std::collections::HashSet::with_capacity(unique_uids.len());
    for chunk in unique_uids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT id FROM users WHERE id IN (");
        let mut sep = qb.separated(", ");
        for &uid in chunk {
            sep.push_bind(uid);
        }
        sep.push_unseparated(")");
        let found: Vec<i64> = qb.build_query_scalar().fetch_all(&mut **tx).await?;
        existing_uids.extend(found);
    }
    let to_insert: Vec<&NewUserNotification> = deduped
        .into_iter()
        .filter(|item| existing_uids.contains(&item.user_id))
        .collect();
    if to_insert.is_empty() {
        return Ok(Vec::new());
    }

    let mut inserted = Vec::with_capacity(to_insert.len());
    for chunk in to_insert.chunks(50) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, proposal_id, highlight_cells, is_read, created_at) ",
        );
        qb.push_values(chunk, |mut b, item| {
            b.push_bind(season_id)
                .push_bind(item.user_id)
                .push_bind(&item.kind)
                .push_bind(&item.title)
                .push_bind(&item.message)
                .push_bind(item.action_kind.as_deref())
                .push_bind(item.action_target_id)
                .push_bind(Option::<i64>::None)
                .push_bind(item.highlight_cells.as_deref())
                .push_bind(i64::from(item.is_read))
                .push_bind(&now);
        });
        qb.push(" RETURNING user_id, id");
        let rows: Vec<(i64, i64)> = qb.build_query_as().fetch_all(&mut **tx).await?;
        inserted.extend(rows);
    }
    Ok(inserted)
}

/// 既存トランザクション内で複数ユーザーの通知を一括挿入する（同一バッチ内重複は自動排除）
pub async fn insert_user_notifications_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    items: &[NewUserNotification],
) -> Result<usize, sqlx::Error> {
    insert_proposal_notifications_in_tx(tx, season_id, items, None).await
}

pub async fn insert_proposal_notifications_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    items: &[NewUserNotification],
    proposal_id: Option<i64>,
) -> Result<usize, sqlx::Error> {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    let mut deduped: Vec<&NewUserNotification> = Vec::with_capacity(items.len());
    for item in items {
        if item.user_id <= 0 {
            continue;
        }
        let key = (
            item.user_id,
            item.kind.as_str(),
            item.title.as_str(),
            item.message.as_str(),
            item.action_kind.as_deref(),
            item.action_target_id,
            item.highlight_cells.as_deref(),
        );
        if seen.insert(key) {
            deduped.push(item);
        }
    }
    if deduped.is_empty() {
        return Ok(0);
    }

    let mut unique_uids: Vec<i64> = deduped
        .iter()
        .map(|item| item.user_id)
        .filter(|&uid| uid > 0)
        .collect();
    unique_uids.sort_unstable();
    unique_uids.dedup();
    if unique_uids.is_empty() {
        return Ok(0);
    }

    let now = now_rfc3339();
    let mut existing_uids: std::collections::HashSet<i64> =
        std::collections::HashSet::with_capacity(unique_uids.len());
    for chunk in unique_uids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT id FROM users WHERE id IN (");
        let mut sep = qb.separated(", ");
        for &uid in chunk {
            sep.push_bind(uid);
        }
        sep.push_unseparated(")");
        let found: Vec<i64> = qb.build_query_scalar().fetch_all(&mut **tx).await?;
        existing_uids.extend(found);
    }
    let to_insert: Vec<&NewUserNotification> = deduped
        .into_iter()
        .filter(|item| existing_uids.contains(&item.user_id))
        .collect();
    if to_insert.is_empty() {
        return Ok(0);
    }

    let mut inserted = 0usize;
    for chunk in to_insert.chunks(50) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, proposal_id, highlight_cells, is_read, created_at) ",
        );
        qb.push_values(chunk, |mut b, item| {
            b.push_bind(season_id)
                .push_bind(item.user_id)
                .push_bind(&item.kind)
                .push_bind(&item.title)
                .push_bind(&item.message)
                .push_bind(item.action_kind.as_deref())
                .push_bind(item.action_target_id)
                .push_bind(proposal_id)
                .push_bind(item.highlight_cells.as_deref())
                .push_bind(i64::from(item.is_read))
                .push_bind(&now);
        });
        let res = qb.build().execute(&mut **tx).await?;
        inserted += res.rows_affected() as usize;
    }
    Ok(inserted)
}

/// 既存トランザクション内で全登録ユーザーへ同一内容の通知を一括挿入する
pub async fn insert_user_notifications_for_all_users_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    kind: &str,
    title: &str,
    message: &str,
) -> Result<usize, sqlx::Error> {
    let now = now_rfc3339();
    let res = sqlx::query(
        r#"
        INSERT INTO user_notifications
            (season_id, user_id, kind, title, message, action_kind, action_target_id, highlight_cells, is_read, created_at)
        SELECT ?, id, ?, ?, ?, NULL, NULL, NULL, 0, ?
        FROM users
        "#,
    )
    .bind(season_id)
    .bind(kind)
    .bind(title)
    .bind(message)
    .bind(&now)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected() as usize)
}

/// 単一 `begin_immediate` トランザクション内で複数ユーザーの通知を一括挿入する（同一バッチ内重複は自動排除）
pub async fn insert_user_notifications(
    pool: &SqlitePool,
    season_id: i64,
    items: &[NewUserNotification],
) -> Result<usize, sqlx::Error> {
    if items.iter().all(|item| item.user_id <= 0) {
        return Ok(0);
    }
    let mut tx = begin_immediate(pool).await?;
    let inserted = insert_user_notifications_in_tx(&mut tx, season_id, items).await?;
    tx.commit().await?;
    Ok(inserted)
}

/// 指定の要対応アクション（`join_request` / `ceasefire_offer`）に紐づく未読通知をトランザクション内で既読化する
pub async fn mark_action_notifications_read_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    action_kind: &str,
    action_target_id: i64,
    user_ids: Option<&[i64]>,
) -> Result<u64, sqlx::Error> {
    if let Some(uids) = user_ids {
        let valid_uids: Vec<i64> = uids.iter().copied().filter(|&id| id > 0).collect();
        if valid_uids.is_empty() {
            return Ok(0);
        }
        let mut updated = 0u64;
        for chunk in valid_uids.chunks(500) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE user_notifications SET is_read = 1 WHERE season_id = ",
            );
            qb.push_bind(season_id);
            qb.push(" AND action_kind = ");
            qb.push_bind(action_kind);
            qb.push(" AND action_target_id = ");
            qb.push_bind(action_target_id);
            qb.push(" AND is_read = 0 AND user_id IN (");
            let mut sep = qb.separated(", ");
            for &uid in chunk {
                sep.push_bind(uid);
            }
            sep.push_unseparated(")");
            let res = qb.build().execute(&mut **tx).await?;
            updated += res.rows_affected();
        }
        return Ok(updated);
    }

    let res = sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ? AND action_kind = ? AND action_target_id = ? AND is_read = 0
        "#,
    )
    .bind(season_id)
    .bind(action_kind)
    .bind(action_target_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// 複数の `action_target_id` に紐づく未読の要対応通知を宛先ユーザー限定でトランザクション内一括既読化する
pub async fn mark_action_notifications_read_for_targets_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    action_kind: &str,
    action_target_ids: &[i64],
    user_ids: &[i64],
) -> Result<u64, sqlx::Error> {
    let valid_ids: Vec<i64> = action_target_ids
        .iter()
        .copied()
        .filter(|&id| id > 0)
        .collect();
    let valid_uids: Vec<i64> = user_ids.iter().copied().filter(|&id| id > 0).collect();
    if valid_ids.is_empty() || valid_uids.is_empty() {
        return Ok(0);
    }
    let mut updated = 0u64;
    // SQLite のバインド変数上限（999）を超えないよう target / user の両軸を 400 件ずつ分割する
    for target_chunk in valid_ids.chunks(400) {
        for user_chunk in valid_uids.chunks(400) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE user_notifications SET is_read = 1 WHERE season_id = ",
            );
            qb.push_bind(season_id);
            qb.push(" AND action_kind = ");
            qb.push_bind(action_kind);
            qb.push(" AND is_read = 0 AND action_target_id IN (");
            let mut sep = qb.separated(", ");
            for &target_id in target_chunk {
                sep.push_bind(target_id);
            }
            sep.push_unseparated(") AND user_id IN (");
            let mut usep = qb.separated(", ");
            for &uid in user_chunk {
                usep.push_bind(uid);
            }
            usep.push_unseparated(")");
            let res = qb.build().execute(&mut **tx).await?;
            updated += res.rows_affected();
        }
    }
    Ok(updated)
}

/// 指定ユーザーの未読要対応通知（参加申請・停戦提案・割譲提案/要求・ポイント要求）をトランザクション内で一括既読化する
pub async fn mark_user_action_notifications_read_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    user_id: i64,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ?
          AND user_id = ?
          AND is_read = 0
          AND action_kind IN ('join_request', 'ceasefire_offer', 'cession_offer', 'point_request')
        "#,
    )
    .bind(season_id)
    .bind(user_id)
    .execute(&mut **tx)
    .await?;
    Ok(res.rows_affected())
}

/// 指定ユーザーの最新通知一覧（各カテゴリ最大 `limit` 件）および未読総数を取得する
#[cfg(test)]
pub async fn list_user_notifications(
    pool: &SqlitePool,
    season_id: i64,
    user_id: i64,
    limit: i64,
) -> Result<(Vec<UserNotificationRow>, i64), sqlx::Error> {
    let mut tx = pool.begin().await?;
    list_user_notifications_in_tx(&mut tx, season_id, user_id, limit).await
}

// 宛先勢力を記録していない旧申請通知も、所属を確認できないため返さない。
macro_rules! visible_notification_sql {
    () => {
        "(kind != 'faction' OR title NOT IN ('同盟加盟申請','同盟加盟申請の結果','同盟加盟申請の取り下げ')
          OR (action_target_id > 0 AND action_target_id = (SELECT faction_id FROM users WHERE id=user_notifications.user_id)))"
    };
}
pub(super) use visible_notification_sql;

pub async fn list_user_notifications_in_tx(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
    limit: i64,
) -> Result<(Vec<UserNotificationRow>, i64), sqlx::Error> {
    let clamped_limit = limit.clamp(1, MAX_NOTIF_PER_CATEGORY);
    const LIST_USER_NOTIFICATIONS_SQL: &str = concat!(
        "SELECT id, kind, title, message, action_kind, action_target_id, proposal_id, highlight_cells, is_read, created_at ",
        "FROM (SELECT id, kind, title, message, action_kind, action_target_id, proposal_id, highlight_cells, is_read, created_at, ",
        "ROW_NUMBER() OVER (PARTITION BY ",
        notif_category_case_sql!(),
        " ORDER BY id DESC) AS rn ",
        "FROM user_notifications WHERE user_id = ? AND season_id = ? AND ", visible_notification_sql!(), ") ",
        "WHERE rn <= ? ORDER BY id DESC",
    );
    let rows = sqlx::query(LIST_USER_NOTIFICATIONS_SQL)
    .bind(user_id)
    .bind(season_id)
    .bind(clamped_limit)
    .fetch_all(&mut *conn)
    .await?;

    let items = rows
        .into_iter()
        .map(|r| UserNotificationRow {
            id: r.get("id"),
            kind: r.get("kind"),
            title: r.get("title"),
            message: r.get("message"),
            action_kind: r.get("action_kind"),
            action_target_id: r.get("action_target_id"),
            proposal_id: r.get("proposal_id"),
            highlight_cells: parse_notification_highlight_cells(r.get("highlight_cells")),
            read: r.get::<i64, _>("is_read") != 0,
            created_at: r.get("created_at"),
        })
        .collect();

    let unread_count: i64 = sqlx::query_scalar(
        concat!("SELECT COUNT(*) FROM user_notifications WHERE user_id = ? AND season_id = ? AND is_read = 0 AND ", visible_notification_sql!()),
    )
    .bind(user_id)
    .bind(season_id)
    .fetch_one(&mut *conn)
    .await?;

    Ok((items, unread_count))
}

/// 指定ユーザーの現シーズン通知の最大 ID（存在しない場合は 0）を返す
pub async fn max_user_notification_id(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(MAX(id), 0) FROM user_notifications WHERE user_id = ? AND season_id = ?",
    )
    .bind(user_id)
    .bind(season_id)
    .fetch_one(&mut *conn)
    .await
}

/// 指定ユーザーの通知を全件（確定済み上限 ID 以下）または ID 指定で既読化する
pub async fn mark_user_notifications_read(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
    all: bool,
    ids: &[i64],
) -> Result<u64, sqlx::Error> {
    if all {
        let up_to_id = max_user_notification_id(conn, season_id, user_id).await?;
        return mark_user_notifications_read_up_to(conn, season_id, user_id, up_to_id).await;
    }

    let valid_ids: Vec<i64> = ids.iter().copied().filter(|&id| id > 0).collect();
    if valid_ids.is_empty() {
        return Ok(0);
    }
    let mut updated = 0u64;
    for chunk in valid_ids.chunks(500) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "UPDATE user_notifications SET is_read = 1 WHERE user_id = ",
        );
        qb.push_bind(user_id);
        qb.push(" AND season_id = ");
        qb.push_bind(season_id);
        qb.push(" AND is_read = 0 AND id IN (");
        let mut sep = qb.separated(", ");
        for &nid in chunk {
            sep.push_bind(nid);
        }
        sep.push_unseparated(")");
        let res = qb.build().execute(&mut *conn).await?;
        updated += res.rows_affected();
    }
    Ok(updated)
}

/// 指定ユーザーの現シーズン通知のうち `id <= up_to_id` の未読分だけを既読化する
pub async fn mark_user_notifications_read_up_to(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
    up_to_id: i64,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        "UPDATE user_notifications SET is_read = 1 WHERE user_id = ? AND season_id = ? AND is_read = 0 AND id <= ?",
    )
    .bind(user_id)
    .bind(season_id)
    .bind(up_to_id)
    .execute(&mut *conn)
    .await?;
    Ok(res.rows_affected())
}

/// 指定ユーザーの現シーズン通知履歴を全削除する
#[cfg(test)]
pub async fn clear_user_notifications(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
) -> Result<u64, sqlx::Error> {
    let up_to_id = max_user_notification_id(conn, season_id, user_id).await?;
    clear_user_notifications_up_to(conn, season_id, user_id, up_to_id).await
}

/// 指定ユーザーの現シーズン通知のうち `id <= up_to_id` だけを削除する
pub async fn clear_user_notifications_up_to(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
    user_id: i64,
    up_to_id: i64,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        "DELETE FROM user_notifications WHERE user_id = ? AND season_id = ? AND id <= ?",
    )
    .bind(user_id)
    .bind(season_id)
    .bind(up_to_id)
    .execute(&mut *conn)
    .await?;
    Ok(res.rows_affected())
}

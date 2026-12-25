use super::super::{
    normalize_user_session_expiries, INVALIDATE_LEAVING_PAIR, INVALIDATE_WAR_OFFERS_TRIGGER,
};
use sqlx::SqliteConnection;

pub(in crate::db::schema) async fn migrate_schema_v1_to_v17(
    conn: &mut SqliteConnection,
    version: i64,
) -> Result<(), sqlx::Error> {
    if version == 0 {
        // 移行前の加入Tickは不明のため NULL（待機済み）を維持する。
        // 全加入経路で同じ基準を使い、毎Tickの更新は1行に限定する。
        for sql in [
            "ALTER TABLE faction_members ADD COLUMN joined_tick INTEGER",
            "CREATE TABLE membership_clock (id INTEGER PRIMARY KEY CHECK(id = 1), ticks INTEGER NOT NULL)",
            "INSERT INTO membership_clock VALUES (1, 0)",
            "CREATE TRIGGER record_join_tick AFTER INSERT ON faction_members
             BEGIN
                UPDATE faction_members SET joined_tick = (SELECT ticks FROM membership_clock WHERE id = 1)
                WHERE faction_id = NEW.faction_id AND user_id = NEW.user_id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    }
    if version < 2 {
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_users_recent_disconnect
                     ON users(last_disconnected_at) WHERE last_disconnected_at IS NOT NULL")
            .execute(&mut *conn).await?;
    }
    if version < 3 {
        sqlx::query("DROP INDEX IF EXISTS idx_user_notifications_season_user_kind")
            .execute(&mut *conn).await?;
        sqlx::query("CREATE INDEX idx_user_notifications_season_user_kind
                     ON user_notifications (season_id, user_id, kind, title)")
            .execute(&mut *conn).await?;
    }
    if version < 4 {
        for table in ["ceasefire_proposals", "war_offers"] {
            let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='expires_tick')")
                .bind(table).fetch_one(&mut *conn).await?;
            if !exists {
                for column in ["expires_tick", "effective_tick"] {
                    sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0")))
                        .execute(&mut *conn).await?;
                }
                // 旧提案の作成Tickは復元できないため移行時から通常の受付期間を確保する。
                sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {table} SET expires_tick=(SELECT ticks+20 FROM membership_clock),
                    effective_tick=(SELECT ticks+30 FROM membership_clock)")))
                    .execute(&mut *conn).await?;
            }
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE INDEX IF NOT EXISTS idx_{table}_expiry ON {table}(expires_tick)")))
                .execute(&mut *conn).await?;
        }
        for sql in [
            "CREATE TABLE IF NOT EXISTS ceasefire_schedules(
                season_id INTEGER NOT NULL, war_id INTEGER NOT NULL, sender INTEGER NOT NULL,
                recipient INTEGER NOT NULL, effective_tick INTEGER NOT NULL,
                PRIMARY KEY(season_id,war_id,sender,recipient))",
            "CREATE INDEX IF NOT EXISTS idx_cf_due ON ceasefire_schedules(season_id,effective_tick)",
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_cf_joint ON ceasefire_schedules(war_id) WHERE war_id>0",
            "CREATE TABLE IF NOT EXISTS ceasefire_cooldowns(
                season_id INTEGER NOT NULL, war_id INTEGER NOT NULL, sender INTEGER NOT NULL,
                recipient INTEGER NOT NULL, until_tick INTEGER NOT NULL,
                PRIMARY KEY(season_id,war_id,sender,recipient))",
            "CREATE INDEX IF NOT EXISTS idx_cf_until ON ceasefire_cooldowns(until_tick)",
            "CREATE TRIGGER IF NOT EXISTS clear_scheduled_pair AFTER DELETE ON diplomacy_wars BEGIN
                DELETE FROM ceasefire_schedules WHERE season_id=OLD.season_id AND war_id=0
                    AND ((sender=OLD.faction_a AND recipient=OLD.faction_b) OR (sender=OLD.faction_b AND recipient=OLD.faction_a));
             END",
            "CREATE TRIGGER IF NOT EXISTS clear_scheduled_joint AFTER DELETE ON campaigns BEGIN
                DELETE FROM ceasefire_schedules WHERE war_id=OLD.id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    }
    if version < 5 {
        sqlx::query("CREATE TABLE IF NOT EXISTS account_access_stats (
            unix_minute INTEGER PRIMARY KEY,
            peak INTEGER NOT NULL CHECK(peak >= 0)
        )").execute(&mut *conn).await?;
    }
    if version < 6 {
        // 既存購読は次回同期まで配信先で照合する。セッションの自然失効では購読を維持する。
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('push_subscriptions') WHERE name='session_token')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE push_subscriptions ADD COLUMN session_token TEXT REFERENCES sessions(token) ON DELETE SET NULL")
                .execute(&mut *conn).await?;
        }
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_push_session ON push_subscriptions(session_token)")
            .execute(&mut *conn).await?;
    }
    if version < 7 {
        normalize_user_session_expiries(conn).await?;
    }
    // v8 は同盟トリガーのみを更新した系統にも存在するため、撮影テーブルを冪等に補う。
    if version <= 8 {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS timelapse_pending_captures (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                map_generation INTEGER NOT NULL,
                capture_seq INTEGER NOT NULL,
                tick_number INTEGER NOT NULL,
                board_width INTEGER NOT NULL,
                board_height INTEGER NOT NULL,
                snapshot_gz BLOB NOT NULL,
                faction_names_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            )
            "#,
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_timelapse_pending_captures_order ON timelapse_pending_captures (season_id, capture_seq, id)",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 9 {
        for (table, col, def) in [
            ("timelapse_frames", "max_layers", "INTEGER"),
            ("timelapse_frames", "assimilation_required_ticks", "INTEGER"),
            ("timelapse_pending_captures", "max_layers", "INTEGER NOT NULL DEFAULT 10"),
            ("timelapse_pending_captures", "assimilation_required_ticks", "INTEGER NOT NULL DEFAULT 10"),
            ("timelapse_pending_captures", "faction_colors_json", "TEXT NOT NULL DEFAULT '[]'"),
        ] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name = ?)"
            )
            .bind(table)
            .bind(col)
            .fetch_one(&mut *conn)
            .await?;
            if !exists {
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {table} ADD COLUMN {col} {def}")))
                    .execute(&mut *conn)
                    .await?;
            }
        }
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS timelapse_faction_colors (
                season_id INTEGER NOT NULL,
                frame_id INTEGER NOT NULL,
                faction_id INTEGER NOT NULL,
                color_id INTEGER NOT NULL,
                PRIMARY KEY (season_id, faction_id, frame_id)
            )
            "#,
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 10 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_frames') WHERE name = 'content_hash')",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !exists {
            sqlx::query("ALTER TABLE timelapse_frames ADD COLUMN content_hash TEXT")
                .execute(&mut *conn)
                .await?;
        }
    }
    if version < 14 {
        sqlx::query("DROP TRIGGER IF EXISTS invalidate_leaving_pair")
            .execute(&mut *conn)
            .await?;
        sqlx::query(INVALIDATE_LEAVING_PAIR)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DROP TRIGGER IF EXISTS invalidate_war_offers")
            .execute(&mut *conn)
            .await?;
        sqlx::query(INVALIDATE_WAR_OFFERS_TRIGGER)
            .execute(&mut *conn)
            .await?;
    }
    if version < 12 {
        // 新規DBも同じ移行経路を通す。既存の設定値はそのまま版0から開始する。
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('users') WHERE name = 'auto_paint_versions')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE users ADD COLUMN auto_paint_versions TEXT NOT NULL DEFAULT '{}'")
                .execute(&mut *conn).await?;
        }
    }
    if version < 13 {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS admin_ap_grant_ops (
                operation_id TEXT PRIMARY KEY,
                admin_id TEXT NOT NULL,
                target_user_id INTEGER,
                mode TEXT NOT NULL,
                amount INTEGER NOT NULL,
                response_json TEXT NOT NULL,
                created_at_unix INTEGER NOT NULL
            )
            "#,
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_admin_ap_grant_ops_created ON admin_ap_grant_ops (created_at_unix)",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 15 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('season_map_meta') WHERE name = 'max_lake_area_pct')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE season_map_meta ADD COLUMN max_lake_area_pct INTEGER NOT NULL DEFAULT 5")
                .execute(&mut *conn).await?;
        }
    }
    if version < 16 {
        for sql in [
            "CREATE TABLE IF NOT EXISTS alliance_requests (
                id INTEGER PRIMARY KEY AUTOINCREMENT, season_id INTEGER NOT NULL,
                alliance_id INTEGER NOT NULL, faction_id INTEGER NOT NULL, UNIQUE(season_id,faction_id))",
            "CREATE INDEX IF NOT EXISTS idx_alliance_requests ON alliance_requests(alliance_id,id)",
            "CREATE TRIGGER IF NOT EXISTS remove_applicant AFTER DELETE ON factions BEGIN
                DELETE FROM alliance_requests WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS remove_alliance_requests AFTER DELETE ON alliances BEGIN
                DELETE FROM alliance_requests WHERE alliance_id=OLD.id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    }
    if version < 17 {
        for sql in [
            r#"
            CREATE TABLE IF NOT EXISTS admin_seed_factions_ops (
                operation_id TEXT PRIMARY KEY,
                admin_id TEXT NOT NULL,
                season_id INTEGER NOT NULL,
                entity_generation TEXT NOT NULL,
                request_hash TEXT NOT NULL,
                response_json TEXT NOT NULL,
                created_at_unix INTEGER NOT NULL
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_admin_seed_factions_ops_created ON admin_seed_factions_ops (created_at_unix)",
            r#"
            CREATE TABLE IF NOT EXISTS admin_timelapse_capture_ops (
                operation_id TEXT PRIMARY KEY,
                admin_id TEXT NOT NULL,
                season_id INTEGER NOT NULL,
                entity_generation TEXT NOT NULL,
                tick_number INTEGER NOT NULL,
                frame_id INTEGER NOT NULL,
                created_at_unix INTEGER NOT NULL
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_admin_timelapse_capture_ops_created ON admin_timelapse_capture_ops (created_at_unix)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

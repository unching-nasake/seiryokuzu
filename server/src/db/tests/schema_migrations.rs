use super::super::schema::{create_schema, SCHEMA_VERSION};
use super::super::{init_memory_db, load_game_rules};

#[tokio::test]
async fn migrate_v19_groups_parallel_wars_without_changing_diplomacy() {
    use super::super::wars;
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
        VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026'),(4,1,'D',4,4,'2026')")
        .execute(&mut *db).await.unwrap();
    let first = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
    let second = wars::declare(&mut db, 1, 1, 3, "2027").await.unwrap();
    wars::declare(&mut db, 1, 4, 1, "2028").await.unwrap();
    drop(db);
    for sql in [
        "INSERT INTO alliances VALUES(1,1,'BC',1)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,3),(1,1,4)",
        "UPDATE diplomacy_wars SET faction_a_captures=7 WHERE faction_b=2",
        "DROP TRIGGER archive_group_member", "DROP VIEW campaign_events",
        "DROP TABLE campaign_groups", "PRAGMA user_version=19",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let groups = wars::list(&pool, 1).await.unwrap();
    assert_eq!(groups.len(), 3);
    assert!(groups[0]["parent_id"].is_null());
    assert_eq!(groups[1]["parent_id"], first);
    assert_eq!(groups[2]["group_info"]["history"][0]["peak"], 3);
    assert_eq!(groups[2]["group_info"]["defense_name"], "BC");
    sqlx::query("DELETE FROM alliance_members").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM diplomacy_wars WHERE war_id=?").bind(first).execute(&pool).await.unwrap();
    let groups = wars::list(&pool, 1).await.unwrap();
    assert_eq!(groups[1]["id"], second);
    assert_eq!(groups[1]["parent_id"], first);
    let archived = &groups[1]["group_info"]["archived"][0];
    assert_eq!(archived["id"], first);
    assert_eq!(archived["members"][0]["captured"], 7);
    sqlx::query("DELETE FROM diplomacy_wars").execute(&pool).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM campaign_groups").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn migrate_v18_records_active_campaign_once_and_numbers_reverse_rematch() {
    use super::super::wars;
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026')",
        "INSERT INTO campaigns(id,season_id,origin,target,started_at) VALUES(1,1,1,2,'2026')",
        "INSERT INTO war_members(war_id,fid,name,attacking,joined) VALUES(1,1,'A',1,1),(1,2,'B',0,1)",
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES(1,1,2,'2026',1)",
        "DROP TABLE campaign_history",
        "PRAGMA user_version=18",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let groups = wars::list(&pool, 1).await.unwrap();
    let events = groups[0]["history"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0]["at"].is_null());
    assert_eq!(events[0]["peak"], 2);
    sqlx::query("DELETE FROM diplomacy_wars").execute(&pool).await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    wars::declare(&mut db, 1, 2, 1, "2027").await.unwrap();
    let groups = wars::list(&mut *db, 1).await.unwrap();
    assert_eq!(groups[0]["history"][0]["round"], 2);
}

#[tokio::test]
async fn migrate_v15_adds_alliance_requests_and_preserves_invites() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TRIGGER remove_applicant", "DROP TRIGGER remove_alliance_requests",
        "DROP TABLE alliance_requests", "PRAGMA user_version = 15",
        "INSERT INTO alliances(season_id,name,color_id) VALUES(1,'旧同盟',1)",
        "INSERT INTO alliance_invites(season_id,alliance_id,faction_id) VALUES(1,1,2)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    sqlx::query("INSERT INTO alliance_requests(season_id,alliance_id,faction_id) VALUES(1,1,3)")
        .execute(&pool).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT faction_id FROM alliance_invites").fetch_one(&pool).await.unwrap(), 2);
    sqlx::query("DELETE FROM alliances").execute(&pool).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM alliance_requests").fetch_one(&pool).await.unwrap(), 0);
}

#[tokio::test]
async fn migrate_v7_creates_timelapse_pending_captures_table() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE timelapse_pending_captures",
        "PRAGMA user_version = 7",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    sqlx::query(
        "INSERT INTO timelapse_pending_captures (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, created_at) VALUES (1, 0, 1, 1, 10, 10, X'1f8b', '[]', '2026-12-16T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_pending_captures")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn migrate_v8_adds_timelapse_render_rules_and_faction_colors() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE timelapse_faction_colors",
        "ALTER TABLE timelapse_frames DROP COLUMN max_layers",
        "ALTER TABLE timelapse_frames DROP COLUMN assimilation_required_ticks",
        "ALTER TABLE timelapse_pending_captures DROP COLUMN max_layers",
        "ALTER TABLE timelapse_pending_captures DROP COLUMN assimilation_required_ticks",
        "ALTER TABLE timelapse_pending_captures DROP COLUMN faction_colors_json",
        "PRAGMA user_version = 8",
        "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 0, 10, 10, X'1f8b', 0, NULL, '2026-12-16T00:00:00Z')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    // 旧録画の描画ルール列は NULL のまま保持されること
    let legacy_rules: (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT max_layers, assimilation_required_ticks FROM timelapse_frames WHERE season_id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(legacy_rules, (None, None));

    sqlx::query(
        "INSERT INTO timelapse_faction_colors (season_id, frame_id, faction_id, color_id) VALUES (1, 1, 2, 7)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let color: i64 = sqlx::query_scalar(
        "SELECT color_id FROM timelapse_faction_colors WHERE season_id = 1 AND frame_id = 1 AND faction_id = 2",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(color, 7);
}

#[tokio::test]
async fn migrate_v9_adds_timelapse_content_hash_column() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "ALTER TABLE timelapse_frames DROP COLUMN content_hash",
        "PRAGMA user_version = 9",
        "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, created_at) VALUES (1, 0, 10, 10, X'1f8b', 0, NULL, '2026-12-16T00:00:00Z')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    let hash: Option<String> =
        sqlx::query_scalar("SELECT content_hash FROM timelapse_frames WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(hash, None);
}

#[tokio::test]
async fn migrate_v6_caps_extended_sessions_across_batches_without_extending_short_ones() {
    let pool = init_memory_db().await.unwrap();
    let issued = "2026-01-01T09:00:00.999999999+09:00";
    let cap = chrono::DateTime::parse_from_rfc3339(issued).unwrap().timestamp() + 7 * 86400;
    sqlx::query("PRAGMA user_version = 6").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'legacy', 'h', ?)")
        .bind(issued).execute(&pool).await.unwrap();
    sqlx::query(
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM ids WHERE i < 501)
         INSERT INTO sessions (token, user_id, created_at, expires_at_unix)
         SELECT 'legacy-' || i, 1, ?, ? FROM ids",
    )
    .bind(issued).bind(cap + 86400).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix)
                 VALUES ('short', 1, ?, ?), ('invalid', 1, 'invalid', ?)")
        .bind(issued).bind(cap - 1).bind(cap + 86400).execute(&pool).await.unwrap();

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let capped: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE expires_at_unix = ?")
        .bind(cap).fetch_one(&pool).await.unwrap();
    assert_eq!(capped, 501);
    let short: i64 = sqlx::query_scalar("SELECT expires_at_unix FROM sessions WHERE token = 'short'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(short, cap - 1);
    let invalid: i64 = sqlx::query_scalar("SELECT expires_at_unix FROM sessions WHERE token = 'invalid'")
        .fetch_one(&pool).await.unwrap();
    assert!(invalid <= 0);
}

#[tokio::test]
async fn migrate_push_session_from_v5_preserves_subscriptions() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP INDEX idx_push_session",
        "ALTER TABLE push_subscriptions DROP COLUMN session_token",
        "PRAGMA user_version = 5",
        "INSERT INTO users (id, username, password_hash, created_at) VALUES (42, 'push', 'hash', 'now')",
        "INSERT INTO push_subscriptions (user_id, endpoint, p256dh, auth, created_at, updated_at)
         VALUES (42, 'legacy', 'key', 'auth', 'now', 'now')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let row: (String, Option<String>) = sqlx::query_as("SELECT endpoint, session_token FROM push_subscriptions")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(row, ("legacy".into(), None));
}

#[tokio::test]
async fn migrate_access_stats_from_v4_preserves_existing_data() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE account_access_stats",
        "UPDATE membership_clock SET ticks = 123",
        "PRAGMA user_version = 4",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    sqlx::query("INSERT INTO account_access_stats VALUES (1, 7)").execute(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let row: (i64, i64) = sqlx::query_as("SELECT ticks, peak FROM membership_clock, account_access_stats")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(row, (123, 7));
}

#[tokio::test]
async fn migrate_pending_ceasefires_from_v3() {
    let pool = init_memory_db().await.unwrap();
    for table in ["ceasefire_proposals", "war_offers"] {
        for sql in [
            format!("DROP INDEX idx_{table}_expiry"),
            format!("ALTER TABLE {table} DROP COLUMN expires_tick"),
            format!("ALTER TABLE {table} DROP COLUMN effective_tick"),
        ] {
            sqlx::query(&sql).execute(&pool).await.unwrap();
        }
    }
    sqlx::query("ALTER TABLE ceasefire_proposals DROP COLUMN terms_json")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE ceasefire_schedules DROP COLUMN terms_json")
        .execute(&pool)
        .await
        .unwrap();
    for sql in [
        "PRAGMA user_version=3",
        "UPDATE membership_clock SET ticks=123",
        "INSERT INTO ceasefire_proposals VALUES(1,1,1,2,1,'2026')",
        "INSERT INTO war_offers VALUES(1,1,2,1)",
        "UPDATE game_settings SET value=json_remove(value,'$.ceasefire_proposal_ticks','$.ceasefire_grace_ticks','$.ceasefire_expiry_cooldown_ticks') WHERE key='game_rules'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    let rules=load_game_rules(&pool).await.unwrap();
    assert_eq!((rules.ceasefire_proposal_ticks,rules.ceasefire_grace_ticks,rules.ceasefire_expiry_cooldown_ticks),(20,10,0));
    for table in ["ceasefire_proposals", "war_offers"] {
        assert_eq!(sqlx::query_as::<_,(i64,i64)>(&format!("SELECT expires_tick,effective_tick FROM {table}"))
            .fetch_one(&pool).await.unwrap(),(143,153));
    }
}

#[tokio::test]
async fn migrate_membership_clock_and_legacy_rules() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TRIGGER record_join_tick",
        "DROP TABLE membership_clock",
        "ALTER TABLE faction_members DROP COLUMN joined_tick",
        "PRAGMA user_version = 0",
        "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,2,'2026')",
        "UPDATE game_settings SET value = json_remove(value, '$.secession_min_cluster',
         '$.secession_ap_cost', '$.secession_min_ticks') WHERE key = 'game_rules'",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let rules = load_game_rules(&pool).await.unwrap();
    assert_eq!(
        (
            rules.secession_min_cluster,
            rules.secession_ap_cost,
            rules.secession_min_ticks
        ),
        (100, 500, 30)
    );
    sqlx::query("UPDATE membership_clock SET ticks = 42")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,3,'2026')")
        .execute(&pool)
        .await
        .unwrap();
    create_schema(&pool).await.unwrap();
    let joined: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT joined_tick FROM faction_members ORDER BY user_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(joined, vec![None, Some(42)]);
}

#[tokio::test]
async fn migrate_recent_disconnect_index_preserves_users() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP INDEX idx_users_recent_disconnect",
        "PRAGMA user_version = 1",
        "INSERT INTO users(username,password_hash,created_at,last_disconnected_at)
         VALUES ('old', '', '2026', 42), ('initial', '', '2026', NULL)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT username FROM users INDEXED BY idx_users_recent_disconnect WHERE last_disconnected_at >= 42",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(names, ["old"]);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn reject_newer_schema_without_changing_version() {
    let pool = init_memory_db().await.unwrap();
    let future = SCHEMA_VERSION + 1;
    sqlx::query(&format!("PRAGMA user_version = {future}"))
        .execute(&pool).await.unwrap();
    let err = create_schema(&pool).await.unwrap_err();
    assert!(err.to_string().contains("対応上限"));
    let actual: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(actual, future);
}

#[tokio::test]
async fn reject_newer_schema_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_future_{}.db", rand::random::<u64>()));
    let pool = super::super::init_db(&path).await.unwrap();
    pool.close().await;

    let future = SCHEMA_VERSION + 1;
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
    sqlx::query(&format!("PRAGMA user_version = {future}")).execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("対応上限"), "{err}");
    assert_eq!(before, after, "上位バージョンDBのファイル内容がWAL切替で書き換わってはいけません");
    assert!(!wal_exists, "上位バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_newer_schema_empty_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_future_empty_{}.db", rand::random::<u64>()));
    let future = SCHEMA_VERSION + 1;
    let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode = DELETE")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(mode.eq_ignore_ascii_case("delete"), "事前状態は DELETE モードであるべきです: {mode}");
    sqlx::query(&format!("PRAGMA user_version = {future}")).execute(&mut conn).await.unwrap();
    let object_count: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(object_count, 0, "テーブルを持たない空DBであるべきです");
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("対応上限"), "{err}");
    assert_eq!(before, after, "空の上位バージョンDBのファイル内容がWAL切替やVACUUMで書き換わってはいけません");
    assert!(!wal_exists, "空の上位バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn reject_current_version_empty_file_db_before_wal_changes_the_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("seiryokuzu_current_empty_{}.db", rand::random::<u64>()));
    let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode = DELETE")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert!(mode.eq_ignore_ascii_case("delete"));
    sqlx::query(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("空のDBにバージョン番号"), "{err}");
    assert_eq!(before, after, "空の現行バージョンDBのファイル内容が書き換わってはいけません");
    assert!(!wal_exists, "空の現行バージョンDBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn migrate_notification_index_includes_category_title() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP INDEX idx_user_notifications_season_user_kind",
        "CREATE INDEX idx_user_notifications_season_user_kind ON user_notifications(season_id,user_id,kind)",
        "PRAGMA user_version = 2",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_index_info('idx_user_notifications_season_user_kind') ORDER BY seqno"
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(cols, ["season_id", "user_id", "kind", "title"]);
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);
}

#[tokio::test]
async fn reject_empty_db_with_nonzero_version_before_wal_or_schema_write() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    for bad_version in [1_i64, SCHEMA_VERSION] {
        let path = std::env::temp_dir().join(format!(
            "seiryokuzu_empty_v{bad_version}_{}.db",
            rand::random::<u64>()
        ));
        let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
        sqlx::query(&format!("PRAGMA user_version = {bad_version}"))
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();

        let before = std::fs::read(&path).unwrap();
        let err = super::super::init_db(&path).await.unwrap_err().to_string();
        let after = std::fs::read(&path).unwrap();
        let mut wal = path.as_os_str().to_os_string();
        wal.push("-wal");
        let wal_exists = std::path::PathBuf::from(wal).exists();
        let _ = std::fs::remove_file(&path);

        assert!(err.contains("空のDBにバージョン番号"), "{err}");
        assert_eq!(before, after, "空の番号付きDB (v{bad_version}) が書き換わってはいけません");
        assert!(!wal_exists, "空の番号付きDBに対して -wal ファイルを作成してはいけません");
    }
}

#[tokio::test]
async fn reject_db_missing_required_structure_before_wal_or_schema_write() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!(
        "seiryokuzu_missing_struct_{}.db",
        rand::random::<u64>()
    ));
    let pool = super::super::init_db(&path).await.unwrap();
    pool.close().await;

    // 必須テーブル（membership_clock）が欠けた v7 DB を作成し DELETE モードに戻す
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("DROP TABLE membership_clock").execute(&mut conn).await.unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("必須構造が不足"), "{err}");
    assert!(err.contains("membership_clock"), "{err}");
    assert_eq!(before, after, "必須構造欠損DBが書き換わってはいけません");
    assert!(!wal_exists, "必須構造欠損DBに対して -wal ファイルを作成してはいけません");
}

#[tokio::test]
async fn migrate_v7_updates_invalidate_war_offers_trigger_for_existing_db() {
    let pool = init_memory_db().await.unwrap();
    // 旧 v7 トリガーへ戻して移行対象 DB を再現する
    for sql in [
        "DROP TRIGGER invalidate_war_offers",
        "CREATE TRIGGER invalidate_war_offers AFTER DELETE ON alliance_members BEGIN
          DELETE FROM war_offers WHERE sender=OLD.faction_id OR recipient=OLD.faction_id
            OR war_id IN (SELECT war_id FROM war_members WHERE seat=OLD.id);
          DELETE FROM war_wait WHERE war_id IN (SELECT war_id FROM war_members WHERE seat=OLD.id)
            AND defender=OLD.faction_id;
         END",
        "PRAGMA user_version = 7",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    // 勢力1(単独参戦) vs 同盟Y(勢力2,3) の戦争1 と、勢力1が後から加入した無関係同盟Z を用意
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026'),(4,1,'D',4,4,'2026')",
        "INSERT INTO alliances VALUES(1,1,'Y',1),(2,1,'Z',2)",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id)
         VALUES(10,1,1,2),(11,1,1,3),(20,1,2,1),(21,1,2,4)",
        "INSERT INTO campaigns(id,season_id,origin,target,started_at,defense_name) VALUES(1,1,1,2,'2026','Y')",
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES(1,1,2,'2026',1)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         VALUES(1,1,'A',NULL,1,1),(1,2,'B',10,0,1)",
        "INSERT INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(1,1,2,20,30)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 1) 戦争1に無関係な同盟Zから勢力1が離脱しても、戦争1の一括停戦提案は消えないこと
    sqlx::query("DELETE FROM alliance_members WHERE id = 20")
        .execute(&pool)
        .await
        .unwrap();
    let offers_after_unrelated: i64 =
        sqlx::query_scalar("SELECT count(*) FROM war_offers WHERE war_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        offers_after_unrelated, 1,
        "無関係な同盟離脱では戦争1の一括停戦提案が消えてはいけません"
    );

    // 2) 戦争1の参加席・代表である勢力2が同盟Yから離脱した場合は一括停戦提案が消えること
    sqlx::query("DELETE FROM alliance_members WHERE id = 10")
        .execute(&pool)
        .await
        .unwrap();
    let offers_after_rep_change: i64 =
        sqlx::query_scalar("SELECT count(*) FROM war_offers WHERE war_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        offers_after_rep_change, 0,
        "参加席・代表が変わった場合は一括停戦提案が削除されるべきです"
    );
}

#[tokio::test]
async fn reject_db_missing_membership_clock_row_before_wal_changes_file() {
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!(
        "seiryokuzu_missing_clock_row_{}.db",
        rand::random::<u64>()
    ));
    let pool = super::super::init_db(&path).await.unwrap();
    pool.close().await;

    // membership_clock の id=1 行を削除して DELETE モードへ戻した破損復元DBを作成
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("DELETE FROM membership_clock WHERE id = 1")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query("PRAGMA journal_mode = DELETE")
        .execute(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_exists = std::path::PathBuf::from(wal).exists();
    let _ = std::fs::remove_file(&path);

    assert!(err.contains("必須行が不足"), "{err}");
    assert!(err.contains("membership_clock[id=1]"), "{err}");
    assert_eq!(
        before, after,
        "membership_clock 必須行欠損DBがWAL切替で書き換わってはいけません"
    );
    assert!(
        !wal_exists,
        "membership_clock 必須行欠損DBに対して -wal ファイルを作成してはいけません"
    );
}

#[tokio::test]
async fn migrate_both_v8_branches_and_v10_to_v11() {
    for (version, has_pending) in [(8, false), (8, true), (10, true)] {
        let pool = init_memory_db().await.unwrap();
        if !has_pending {
            sqlx::query("DROP TABLE timelapse_pending_captures").execute(&pool).await.unwrap();
        } else {
            sqlx::query("INSERT INTO timelapse_pending_captures (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, created_at) VALUES (1, 0, 1, 1, 10, 10, X'1f8b', '[]', '2026-12-16T00:00:00Z')")
                .execute(&pool).await.unwrap();
        }
        for sql in [
            "DROP TRIGGER invalidate_war_offers",
            &format!("PRAGMA user_version = {version}"),
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        create_schema(&pool).await.unwrap();
        create_schema(&pool).await.unwrap();
        let row: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT user_version FROM pragma_user_version),
                    (SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name='invalidate_war_offers'),
                    (SELECT COUNT(*) FROM timelapse_pending_captures WHERE snapshot_gz=X'1f8b')",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(row, (SCHEMA_VERSION, 1, i64::from(has_pending)));
    }
}

#[tokio::test]
async fn timelapse_preflight_rejects_incomplete_v9_and_v10_before_wal_or_upgrade() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let dir = std::env::temp_dir().join(format!("timelapse_preflight_{}", rand::random::<u64>()));
    std::fs::create_dir(&dir).unwrap();
    let template = dir.join("template.db");
    let pool = super::super::init_db(&template).await.unwrap();
    // テンプレート単体を複製できるよう、作成直後のスキーマを本体へ反映する。
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(&pool).await.unwrap();
    pool.close().await;
    for version in [9, 10] {
        for (i, damage) in [
            "",
            "DROP TABLE timelapse_pending_captures",
            "DROP TABLE timelapse_faction_colors",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN faction_colors_json",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN snapshot_gz",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN max_layers",
            "ALTER TABLE timelapse_pending_captures DROP COLUMN assimilation_required_ticks",
            "ALTER TABLE timelapse_faction_colors DROP COLUMN color_id",
            "ALTER TABLE timelapse_frames DROP COLUMN max_layers",
            "ALTER TABLE timelapse_frames DROP COLUMN assimilation_required_ticks",
            "ALTER TABLE timelapse_frames DROP COLUMN content_hash",
        ].into_iter().enumerate() {
            if version == 9 && damage.ends_with("content_hash") {
                continue;
            }
            let path = dir.join(format!("v{version}_{i}.db"));
            std::fs::copy(&template, &path).unwrap();
            let opts = SqliteConnectOptions::new().filename(&path);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            sqlx::query("PRAGMA journal_mode = DELETE").execute(&mut conn).await.unwrap();
            if version == 9 {
                sqlx::query("ALTER TABLE timelapse_frames DROP COLUMN content_hash")
                    .execute(&mut conn).await.unwrap();
            }
            if !damage.is_empty() {
                sqlx::query(damage).execute(&mut conn).await.unwrap();
            }
            sqlx::query(&format!("PRAGMA user_version = {version}"))
                .execute(&mut conn).await.unwrap();
            conn.close().await.unwrap();
            let before = std::fs::read(&path).unwrap();
            let result = super::super::init_db(&path).await;
            if damage.is_empty() {
                let pool = result.unwrap();
                let upgraded: i64 = sqlx::query_scalar("PRAGMA user_version")
                    .fetch_one(&pool).await.unwrap();
                assert_eq!(upgraded, SCHEMA_VERSION);
                sqlx::query("SELECT content_hash FROM timelapse_frames")
                    .execute(&pool).await.unwrap();
                pool.close().await;
            } else {
                let err = result.unwrap_err().to_string();
                assert!(err.contains("missing=") && err.contains("timelapse"), "{damage}: {err}");
                assert!(std::fs::read(&path).unwrap() == before, "{damage}");
                assert!(!path.with_extension("db-wal").exists());
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn v11_preserves_auto_paint_settings_and_initializes_versions() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "ALTER TABLE users DROP COLUMN auto_paint_versions",
        "INSERT INTO users (id, username, password_hash, created_at, auto_paint_pct) VALUES (1, 'legacy', 'h', 'now', 75)",
        "PRAGMA user_version = 11",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    let row: (i64, String) = sqlx::query_as("SELECT auto_paint_pct, auto_paint_versions FROM users WHERE id = 1")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(row, (75, "{}".to_owned()));
}

#[tokio::test]
async fn migrate_v13_splits_pair_and_representative_invalidation() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TRIGGER invalidate_leaving_pair",
        "DROP TRIGGER invalidate_war_offers",
        "CREATE TRIGGER invalidate_war_offers AFTER DELETE ON alliance_members BEGIN
          DELETE FROM war_offers WHERE war_id IN (SELECT war_id FROM war_members WHERE seat=OLD.id);
         END",
        "PRAGMA user_version = 13",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name IN
         ('invalidate_leaving_pair','invalidate_war_offers') AND sql LIKE '%war_joint%'"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
}

#[tokio::test]
async fn migrate_v12_creates_admin_ap_grant_ops_table() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE admin_ap_grant_ops",
        "PRAGMA user_version = 12",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('admin_ap_grant_ops') ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        cols,
        [
            "operation_id",
            "admin_id",
            "target_user_id",
            "mode",
            "amount",
            "response_json",
            "created_at_unix",
        ]
    );
}

#[tokio::test]
async fn migrate_v16_creates_admin_ops_idempotency_tables() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE admin_seed_factions_ops",
        "DROP TABLE admin_timelapse_capture_ops",
        "PRAGMA user_version = 16",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let seed_cols: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('admin_seed_factions_ops') ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        seed_cols,
        [
            "operation_id",
            "admin_id",
            "season_id",
            "entity_generation",
            "request_hash",
            "response_json",
            "created_at_unix",
        ]
    );
    let tl_cols: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('admin_timelapse_capture_ops') ORDER BY cid",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        tl_cols,
        [
            "operation_id",
            "admin_id",
            "season_id",
            "entity_generation",
            "tick_number",
            "frame_id",
            "created_at_unix",
        ]
    );
}

#[tokio::test]
async fn v14_defaults_lake_area_and_preserves_saved_terrain() {
    use super::super::{begin_immediate, load_existing_board_only, persist_board_in_tx};
    use crate::{board::Board, map_gen::MapGenParams};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams {
        max_lake_count: Some(2),
        ..MapGenParams::default_with_seed(123)
    };
    // 既定の5%を超える湖を持つ旧盤面。移行時に埋め戻されないこと。
    let mut terrain = vec![0; 250 * 250];
    for y in 10..110 {
        terrain[y * 250 + 10..y * 250 + 110].fill(1);
    }
    for y in 40..70 {
        terrain[y * 250 + 40..y * 250 + 70].fill(0);
    }
    let board = Board::from_terrain(250, 250, &terrain);
    let mut tx = begin_immediate(&pool).await.unwrap();
    persist_board_in_tx(&mut tx, 1, &params, &board).await.unwrap();
    tx.commit().await.unwrap();
    for sql in [
        "ALTER TABLE season_map_meta DROP COLUMN max_lake_area_pct",
        "PRAGMA user_version = 14",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    let (loaded, meta) = load_existing_board_only(&pool, 1).await.unwrap().unwrap();
    assert_eq!(meta.max_lake_area_pct, 5);
    assert_eq!(meta, params);
    assert!(loaded.cells == board.cells);
}

#[tokio::test]
async fn v15_rejects_missing_lake_area_before_wal() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let path = std::env::temp_dir().join(format!("lake_preflight_{}.db", rand::random::<u64>()));
    let pool = super::super::init_db(&path).await.unwrap();
    pool.close().await;
    let opts = SqliteConnectOptions::new().filename(&path);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    for sql in [
        "PRAGMA journal_mode = DELETE",
        "ALTER TABLE season_map_meta DROP COLUMN max_lake_area_pct",
        "PRAGMA user_version = 15",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = super::super::init_db(&path).await.unwrap_err().to_string();
    let unchanged = std::fs::read(&path).unwrap() == before;
    let wal = path.with_extension("db-wal").exists();
    std::fs::remove_file(&path).unwrap();
    assert!(err.contains("missing=season_map_meta.max_lake_area_pct"), "{err}");
    assert!(unchanged && !wal);
}

#[tokio::test]
async fn migrate_v17_adds_faction_member_joined_gen_and_trigger() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TRIGGER IF EXISTS assign_faction_member_gen",
        "DROP TABLE IF EXISTS faction_member_gen_seq",
        "ALTER TABLE faction_members DROP COLUMN joined_gen",
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, '2026')",
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, '2026-01-01T00:00:00Z'), (1, 2, '2026-01-02T00:00:00Z')",
        "PRAGMA user_version = 17",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let gens: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, joined_gen FROM faction_members WHERE faction_id = 1 ORDER BY user_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(gens, vec![(1, 1), (2, 2)]);

    // 削除後に同じ勢力へ再加入しても世代を再利用しない
    sqlx::query("DELETE FROM faction_members WHERE faction_id = 1 AND user_id = 2")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 2, '2026-01-03T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rejoined_gen: i64 = sqlx::query_scalar(
        "SELECT joined_gen FROM faction_members WHERE faction_id = 1 AND user_id = 2",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rejoined_gen, 3);
}

#[tokio::test]
async fn migrate_v17_bulk_backfills_mixed_same_timestamp_thousands_and_preserves_v18() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("DROP TRIGGER IF EXISTS assign_faction_member_gen")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE IF EXISTS faction_member_gen_seq")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES
         (1, 1, 'F1', 1, 1, '2026'),
         (2, 1, 'F2', 2, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();

    // 既採番(joined_gen=10, 12)と同時刻の未採番(joined_gen=0)を混在させる
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at, joined_gen) VALUES
         (1, 1, '2026-01-01T00:00:00Z', 10),
         (2, 2, '2026-01-02T00:00:00Z', 12),
         (2, 3, '2026-01-01T00:00:00Z', 0),
         (1, 4, '2026-01-01T00:00:00Z', 0),
         (1, 2, '2026-01-01T00:00:00Z', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    // さらに数千件(2,500件)の未採番を追加して集合バックフィルを検証
    let mut tx = pool.begin().await.unwrap();
    for uid in 100..2600_i64 {
        let fid = if uid % 2 == 0 { 1 } else { 2 };
        let ts = if uid < 1350 {
            "2026-01-03T00:00:00Z"
        } else {
            "2026-01-04T00:00:00Z"
        };
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, joined_at, joined_gen) VALUES (?, ?, ?, 0)",
        )
        .bind(fid)
        .bind(uid)
        .bind(ts)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query("PRAGMA user_version = 17")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // v17 -> 現行スキーマへ移行
    create_schema(&pool).await.unwrap();

    // 既採番値は変更されない
    let existing: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT faction_id, user_id, joined_gen FROM faction_members WHERE (faction_id, user_id) IN ((1, 1), (2, 2)) ORDER BY faction_id, user_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(existing, vec![(1, 1, 10), (2, 2, 12)]);

    // 同時刻未採番は faction_id ASC, user_id ASC 順で max_existing+1 (13) から採番される
    let same_ts: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT faction_id, user_id, joined_gen FROM faction_members
         WHERE (faction_id, user_id) IN ((1, 2), (1, 4), (2, 3))
         ORDER BY joined_gen ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(same_ts, vec![(1, 2, 13), (1, 4, 14), (2, 3, 15)]);

    let (total_rows, min_new, max_new, next_gen): (i64, i64, i64, i64) = (
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_members").fetch_one(&pool).await.unwrap(),
        sqlx::query_scalar("SELECT MIN(joined_gen) FROM faction_members WHERE joined_gen >= 13").fetch_one(&pool).await.unwrap(),
        sqlx::query_scalar("SELECT MAX(joined_gen) FROM faction_members").fetch_one(&pool).await.unwrap(),
        sqlx::query_scalar("SELECT next_gen FROM faction_member_gen_seq WHERE id = 1").fetch_one(&pool).await.unwrap(),
    );
    assert_eq!(total_rows, 2505);
    assert_eq!(min_new, 13);
    assert_eq!(max_new, 12 + 2503);
    assert_eq!(next_gen, max_new + 1);

    // 再起動相当（すでに v18+）では既存世代を一切書き換えない
    create_schema(&pool).await.unwrap();
    let max_after: i64 = sqlx::query_scalar("SELECT MAX(joined_gen) FROM faction_members")
        .fetch_one(&pool)
        .await
        .unwrap();
    let next_after: i64 = sqlx::query_scalar("SELECT next_gen FROM faction_member_gen_seq WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(max_after, max_new);
    assert_eq!(next_after, next_gen);

    // 再加入時は世代を再利用しない
    sqlx::query("DELETE FROM faction_members WHERE faction_id = 1 AND user_id = 4")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 4, '2026-01-05T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rejoined: i64 = sqlx::query_scalar(
        "SELECT joined_gen FROM faction_members WHERE faction_id = 1 AND user_id = 4",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rejoined, next_gen);
}

#[tokio::test]
async fn migrate_v20_adds_entrants_column_and_keeps_legacy_history() {
    let pool = init_memory_db().await.unwrap();

    // v20 相当の状態を再現（entrants 列なし、旧形式の campaign_events ビュー）
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DROP VIEW IF EXISTS campaign_events").execute(&mut *tx).await.unwrap();
    sqlx::query("DROP TABLE IF EXISTS campaign_history").execute(&mut *tx).await.unwrap();
    sqlx::query(
        "CREATE TABLE campaign_history (
            id INTEGER PRIMARY KEY, season_id INTEGER NOT NULL, war_id INTEGER NOT NULL,
            at TEXT, entrant INTEGER, attack_key INTEGER NOT NULL, defense_key INTEGER NOT NULL,
            round INTEGER NOT NULL, peak INTEGER NOT NULL, world INTEGER NOT NULL
        )",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "CREATE VIEW campaign_events AS SELECT war_id, id, json_object(
            'at',at,'entrant',entrant,'attack_alliance',attack_key<0,'defense_alliance',defense_key<0,
            'round',round,'peak',peak,'world',world) AS event FROM campaign_history",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO campaign_history(id,season_id,war_id,at,entrant,attack_key,defense_key,round,peak,world)
         VALUES(1,1,10,'2026-01-01T00:00:00Z',NULL,1,2,1,2,0),
               (2,1,10,'2026-01-01T00:05:00Z',3,1,-1,1,3,0)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 20").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&pool).await.unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    let events: Vec<String> = sqlx::query_scalar(
        "SELECT event FROM campaign_events WHERE war_id=10 ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let ev0: serde_json::Value = serde_json::from_str(&events[0]).unwrap();
    let ev1: serde_json::Value = serde_json::from_str(&events[1]).unwrap();
    assert_eq!(ev0["entrants"], serde_json::json!([]));
    assert_eq!(ev1["entrant"], 3);
    assert_eq!(ev1["entrants"], serde_json::json!([3]));
}

#[tokio::test]
async fn migrate_v18_adds_timelapse_alliances_table_and_pending_column() {
    let pool = init_memory_db().await.unwrap();
    // 履歴テーブルと alliances_json 列の両方がない実 v18 相当の構造を構築し、既存の未確定撮影を残す
    sqlx::query("DROP TABLE IF EXISTS timelapse_alliances")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE IF EXISTS timelapse_pending_captures")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        r#"
        CREATE TABLE timelapse_pending_captures (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            map_generation INTEGER NOT NULL,
            capture_seq INTEGER NOT NULL,
            tick_number INTEGER NOT NULL,
            board_width INTEGER NOT NULL,
            board_height INTEGER NOT NULL,
            snapshot_gz BLOB NOT NULL,
            faction_names_json TEXT NOT NULL,
            faction_colors_json TEXT NOT NULL DEFAULT '[]',
            max_layers INTEGER NOT NULL DEFAULT 10,
            assimilation_required_ticks INTEGER NOT NULL DEFAULT 10,
            created_at TEXT NOT NULL
        )
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE INDEX idx_timelapse_pending_captures_order ON timelapse_pending_captures (season_id, capture_seq, id)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, max_layers, assimilation_required_ticks, created_at)
        VALUES (1, 7, 1, 5, 10, 10, X'1f8b0800', '[[1,"旧勢力"]]', '[[1,3]]', 12, 8, '2026-12-20T00:00:00Z')
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 18")
        .execute(&pool)
        .await
        .unwrap();

    create_schema(&pool).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    let has_table: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'timelapse_alliances')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_table);

    let has_col: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_pending_captures') WHERE name = 'alliances_json')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_col);

    // 既存の未確定撮影が失われず、alliances_json はデフォルト '[]' で補完されること
    let row: (i64, i64, String, String, String, i64, i64) = sqlx::query_as(
        "SELECT capture_seq, tick_number, faction_names_json, faction_colors_json, alliances_json, max_layers, assimilation_required_ticks
         FROM timelapse_pending_captures WHERE season_id = 1 AND capture_seq = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            1,
            5,
            "[[1,\"旧勢力\"]]".to_string(),
            "[[1,3]]".to_string(),
            "[]".to_string(),
            12,
            8,
        )
    );

    // 移行後も同盟情報付きで新規の未確定撮影を保存できること
    sqlx::query(
        r#"
        INSERT INTO timelapse_pending_captures
            (season_id, map_generation, capture_seq, tick_number, board_width, board_height, snapshot_gz, faction_names_json, faction_colors_json, alliances_json, max_layers, assimilation_required_ticks, created_at)
        VALUES (1, 7, 2, 6, 10, 10, X'1f8b0800', '[[1,"新勢力"]]', '[[1,4]]', '[{"id":1,"name":"北盟","color_id":3,"members":[1]}]', 12, 8, '2026-12-20T00:01:00Z')
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let new_alliances: String = sqlx::query_scalar(
        "SELECT alliances_json FROM timelapse_pending_captures WHERE season_id = 1 AND capture_seq = 2",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(new_alliances.contains("北盟"));
}

#[tokio::test]
async fn migrate_v18_adds_timelapse_diplomacy_tables_and_columns() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE IF EXISTS timelapse_diplomacy_snapshots",
        "DROP TABLE IF EXISTS timelapse_events",
        "ALTER TABLE timelapse_frames DROP COLUMN last_event_id",
        "ALTER TABLE timelapse_pending_captures DROP COLUMN diplomacy_state_json",
        "ALTER TABLE timelapse_pending_captures DROP COLUMN last_event_id",
        "PRAGMA user_version = 18",
    ] {
        // v18 状態では DROP COLUMN が失敗する場合もあるため、存在時のみ落とす
        let _ = sqlx::query(sql).execute(&pool).await;
    }
    sqlx::query("PRAGMA user_version = 18").execute(&pool).await.unwrap();

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(version >= 19);

    let has_snapshots: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'timelapse_diplomacy_snapshots')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let has_events: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'timelapse_events')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let has_events_idx: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_timelapse_events_season_id')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let has_last_event_id: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_frames') WHERE name = 'last_event_id')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let has_pending_diplomacy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_pending_captures') WHERE name = 'diplomacy_state_json')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let has_pending_last_event: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_pending_captures') WHERE name = 'last_event_id')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_snapshots);
    assert!(has_events);
    assert!(has_events_idx);
    assert!(has_last_event_id);
    assert!(has_pending_diplomacy);
    assert!(has_pending_last_event);

    // v19 で必須テーブルが欠落していれば検証エラーになること
    sqlx::query("DROP TABLE timelapse_diplomacy_snapshots")
        .execute(&pool)
        .await
        .unwrap();
    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(
        err.contains("table:timelapse_diplomacy_snapshots"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn migrate_v23_adds_protectorate_tables_triggers_and_war_member_column() {
    let pool = init_memory_db().await.unwrap();
    // v23 相当の状態を構築
    for sql in [
        "DROP TRIGGER IF EXISTS remove_protectorate_faction",
        "DROP TRIGGER IF EXISTS invalidate_protectorate_wait",
        "DROP TABLE IF EXISTS protectorates",
        "DROP TABLE IF EXISTS protectorate_proposals",
        "DROP TABLE IF EXISTS protectorate_cooldowns",
        "DROP VIEW IF EXISTS war_roster",
        "DROP TABLE IF EXISTS war_members",
        "CREATE TABLE war_members(war_id INTEGER NOT NULL, fid INTEGER NOT NULL, name TEXT NOT NULL,
          seat INTEGER, attacking INTEGER NOT NULL, joined INTEGER NOT NULL, captured INTEGER NOT NULL DEFAULT 0,
          lost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(war_id,fid))",
        "CREATE INDEX idx_war_fid ON war_members(fid,war_id)",
        "CREATE INDEX idx_war_seat ON war_members(seat)",
        "CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
          CASE WHEN p.seat IS NULL THEN p.fid ELSE
           (SELECT faction_id FROM alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
          END representative
          FROM war_members p JOIN campaigns c ON c.id=p.war_id
          LEFT JOIN alliance_members m ON p.seat=m.id
          LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid",
        "PRAGMA user_version = 23",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 既存勢力・戦争データを用意して v23 -> v24 移行の冪等性を検証
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES
         (1, 1, '宗主国', 1, 1, '2026'),
         (2, 1, '保護国', 2, 2, '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    // 保護国関係・提案・クールダウンを作成し、勢力削除トリガーで自動削除されることを確認
    sqlx::query(
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
         VALUES (1, 1, 2, '2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO protectorate_cooldowns (season_id, faction_id, remaining_ticks)
         VALUES (1, 2, 5)",
    )
    .execute(&pool)
    .await
    .unwrap();

    // 勢力2を削除するとトリガーにより protectorates と protectorate_cooldowns が自動削除される
    sqlx::query("DELETE FROM factions WHERE id = 2 AND season_id = 1")
        .execute(&pool)
        .await
        .unwrap();
    let prot_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorates")
        .fetch_one(&pool)
        .await
        .unwrap();
    let cd_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorate_cooldowns")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(prot_count, 0);
    assert_eq!(cd_count, 0);

    // v24 必須テーブルが欠落していれば検証エラーになること
    sqlx::query("DROP TABLE protectorates")
        .execute(&pool)
        .await
        .unwrap();
    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(
        err.contains("table:protectorates"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn migrate_v24_adds_ceasefire_terms_json_columns() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "ALTER TABLE ceasefire_proposals DROP COLUMN terms_json",
        "ALTER TABLE ceasefire_schedules DROP COLUMN terms_json",
        "PRAGMA user_version = 24",
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
         VALUES (1, 1, 2, 1, '2026-01-01T00:00:00Z', 20, 30)",
        "INSERT INTO ceasefire_schedules (season_id, war_id, sender, recipient, effective_tick)
         VALUES (1, 0, 1, 2, 30)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    let prop_terms: String = sqlx::query_scalar(
        "SELECT terms_json FROM ceasefire_proposals WHERE season_id = 1 AND from_faction_id = 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let sched_terms: String = sqlx::query_scalar(
        "SELECT terms_json FROM ceasefire_schedules WHERE season_id = 1 AND war_id = 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(prop_terms, "[]");
    assert_eq!(sched_terms, "[]");

    // v25 必須カラムが欠落していれば検証エラーになること
    sqlx::query("ALTER TABLE ceasefire_proposals DROP COLUMN terms_json")
        .execute(&pool)
        .await
        .unwrap();
    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(
        err.contains("ceasefire_proposals.terms_json"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn migrate_v25_preserves_protectorate_war_wait_on_alliance_leave() {
    let pool = init_memory_db().await.unwrap();
    // v25 相当の旧トリガーへ戻す
    sqlx::query("DROP TRIGGER IF EXISTS invalidate_war_offers")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER invalidate_war_offers AFTER DELETE ON alliance_members BEGIN
           DELETE FROM war_offers
            WHERE ((sender=OLD.faction_id OR recipient=OLD.faction_id)
                   AND NOT EXISTS (
                       SELECT 1 FROM war_joint
                        WHERE war_id=war_offers.war_id
                          AND ((rep_a=war_offers.sender AND rep_b=war_offers.recipient)
                            OR (rep_a=war_offers.recipient AND rep_b=war_offers.sender))
                   ));
           DELETE FROM war_wait WHERE war_id IN (SELECT war_id FROM war_members WHERE seat=OLD.id)
             AND defender=OLD.faction_id;
         END",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 25")
        .execute(&pool)
        .await
        .unwrap();

    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    let now = crate::db::now_rfc3339();
    for (fid, name) in [(1i64, "敵"), (2i64, "保護国"), (3i64, "宗主国"), (4i64, "同盟員")] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'同盟',5) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0)")
        .bind(aid)
        .bind(aid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    // 敵(1)と宗主国(3)は停戦中 -> 敵(1)が保護国(2)へ宣戦すると宗主国(3)は待機(war_wait)に入る
    sqlx::query("INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at) VALUES(1,1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // 同盟由来の待機行（通常ケース）も別 war で作成
    let aid2: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'通常同盟',6) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at) VALUES(5,1,'通常盟主',5,0,1,1,0,1,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,5,1)")
        .bind(aid2)
        .execute(&pool)
        .await
        .unwrap();
    let seat_s: i64 = sqlx::query_scalar("SELECT id FROM alliance_members WHERE alliance_id=? AND faction_id=3")
        .bind(aid)
        .fetch_one(&pool)
        .await
        .unwrap();
    let norm_war: i64 = sqlx::query_scalar("INSERT INTO campaigns(season_id,origin,target,started_at) VALUES(1,1,5,?) RETURNING id")
        .bind(&now)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id) VALUES(?,3,'宗主国',?,0,1,NULL)")
        .bind(norm_war)
        .bind(seat_s)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,1,3)")
        .bind(norm_war)
        .execute(&pool)
        .await
        .unwrap();

    // 1. 保護関係を維持したまま同盟脱退 -> 保護由来の待機は残り、通常同盟の待機は消える
    sqlx::query("DELETE FROM alliance_members WHERE id=?")
        .bind(seat_s)
        .execute(&pool)
        .await
        .unwrap();
    let prot_wait_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND defender=3")
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let norm_wait_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND defender=3")
        .bind(norm_war)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(prot_wait_left, 1, "保護関係が現役なら同盟脱退後も防衛待機が残ること");
    assert_eq!(norm_wait_left, 0, "通常同盟の防衛待機は脱退時に消えること");

    // 2. 停戦満了 -> 宗主国(3)が保護国(2)防衛のため敵(1)と開戦する
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let resumed = crate::db::wars::resume_at_tick(&mut tx, 1, 1, 3, 3)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(resumed, "保護関係維持のまま同盟脱退した宗主国は停戦満了で防衛参戦すること");
    let war_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=1 AND war_id=? AND faction_a=1 AND faction_b=3)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(war_exists);

    // 3. 保護解除時は従来どおり防衛待機が消える
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,1,3)")
        .bind(war_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM protectorates WHERE season_id=1 AND suzerain_faction_id=3 AND protectorate_faction_id=2")
        .execute(&pool)
        .await
        .unwrap();
    let after_release: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND defender=3")
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after_release, 0, "保護解除時は防衛待機が従来どおり消えること");
}

#[tokio::test]
async fn migrate_v26_keeps_active_suzerain_representative_after_alliance_leave() {
    let pool = init_memory_db().await.unwrap();
    // v26 相当の旧 war_roster ビューへ戻す
    sqlx::query("DROP VIEW IF EXISTS war_roster")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
           CASE WHEN p.seat IS NULL THEN p.fid ELSE
            (SELECT faction_id FROM alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
           END representative,
           (p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)) protectorate_active
           FROM war_members p JOIN campaigns c ON c.id=p.war_id
           LEFT JOIN alliance_members m ON p.seat=m.id
           LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 26")
        .execute(&pool)
        .await
        .unwrap();

    let now = crate::db::now_rfc3339();
    for (fid, name) in [
        (1i64, "攻撃A"),
        (2i64, "攻撃同盟X"),
        (3i64, "保護P"),
        (4i64, "宗主S"),
        (5i64, "防衛同盟員D"),
        (6i64, "通常脱退員L"),
        (7i64, "解除済み宗主R"),
        (8i64, "解除済み保護PR"),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let att_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'攻撃同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,2,0)")
        .bind(att_aid)
        .bind(att_aid)
        .execute(&pool)
        .await
        .unwrap();
    let def_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'宗主同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,4,1),(1,?,5,0),(1,?,6,0),(1,?,7,0)")
        .bind(def_aid)
        .bind(def_aid)
        .bind(def_aid)
        .bind(def_aid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,4,3,?1),(1,7,8,?1)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 旧 v26 ビューの下で A(1) が P(3) へ宣戦 -> S(4) が保護関係で自動防衛参戦
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 3, &now, 1)
        .await
        .unwrap();
    // 対照: 通常同盟脱退者 L(6) と、保護解除される宗主 R(7) も防衛参戦済みとして設定
    let pr_r_id: i64 = sqlx::query_scalar("SELECT id FROM protectorates WHERE suzerain_faction_id=7 AND protectorate_faction_id=8")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE war_members SET joined=1, protectorate_id=NULL WHERE war_id=? AND fid=6")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE war_members SET joined=1, protectorate_id=? WHERE war_id=? AND fid=7")
        .bind(pr_r_id)
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,2,5)")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO campaign_history(season_id,war_id,at,entrant,entrants,attack_key,defense_key,round,peak,world)
         VALUES(1,?,?,1,'[1]',1,4,1,2,0)",
    )
    .bind(war_id)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // S(4)・L(6)・R(7) が同盟を脱退し、R の保護関係のみ解除（S-P の保護関係は維持）
    sqlx::query("DELETE FROM alliance_members WHERE faction_id IN (4, 6, 7)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM protectorates WHERE id = ?")
        .bind(pr_r_id)
        .execute(&pool)
        .await
        .unwrap();

    // 移行前の旧 v26 ビューでは S(4) も representative が NULL になっていることを確認
    let old_s_rep: Option<i64> = sqlx::query_scalar(
        "SELECT representative FROM war_roster WHERE war_id=? AND fid=4",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(old_s_rep, None, "移行前の旧 v26 では同盟脱退後の宗主国代表が NULL");

    // v26 -> 最新版へ移行
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    // 戦役・待機・履歴データが保持されていること
    let wait_preserved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=2 AND defender=5")
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let hist_preserved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_history WHERE war_id=?")
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(wait_preserved, 1);
    assert!(hist_preserved >= 1);

    // 確認: 現役宗主国 S(4) の representative は 4、通常脱退員 L(6)・解除済み宗主 R(7) は NULL
    let reps: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT fid, representative FROM war_roster WHERE war_id=? AND fid IN (4, 6, 7) ORDER BY fid",
    )
    .bind(war_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reps, vec![(4, Some(4)), (6, None), (7, None)]);

    // 攻撃側同盟国 X(2) の途中参戦確認・実行で X-P(3) と X-S(4) が成立し、L(6)・R(7) は参戦しない
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let (imm, wait) = crate::db::wars::preview_join_opponents(&mut tx, 1, war_id, 2)
        .await
        .unwrap();
    assert_eq!(imm, vec![3, 4]);
    assert!(wait.is_empty());
    let joined = crate::db::wars::join_invited(&mut tx, 1, war_id, 2, &now)
        .await
        .unwrap();
    assert!(joined);
    tx.commit().await.unwrap();

    let x_wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id=1 AND war_id=? AND (faction_a=2 OR faction_b=2) ORDER BY faction_a, faction_b",
    )
    .bind(war_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(x_wars, vec![(2, 3), (2, 4)], "X-P と X-S が成立し、L・R とは開戦しないこと");
}

#[tokio::test]
async fn migrate_v27_uses_active_alliance_id_for_war_joint_and_preserves_campaign_data() {
    let pool = init_memory_db().await.unwrap();
    // v27 相当の旧 war_joint ビュー（seat 判定）へ戻してから戦役・待機・履歴を作成
    sqlx::query("DROP VIEW IF EXISTS war_joint")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE VIEW war_joint AS SELECT w.war_id,w.faction_a,w.faction_b,
           a.representative rep_a,b.representative rep_b
           FROM diplomacy_wars w JOIN war_roster a ON a.war_id=w.war_id AND a.fid=w.faction_a
           JOIN war_roster b ON b.war_id=w.war_id AND b.fid=w.faction_b
           WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
             AND (a.seat IS NOT NULL OR b.seat IS NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 27")
        .execute(&pool)
        .await
        .unwrap();

    let now = crate::db::now_rfc3339();
    for (fid, name) in [
        (1i64, "無所属A"),
        (2i64, "保護P"),
        (3i64, "宗主S"),
        (4i64, "同盟員D"),
        (5i64, "現役敵X"),
        (6i64, "現役同盟Y"),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let aid_s: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'S同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let aid_y: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'Y同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,1),(1,?,4,0),(1,?,6,1)")
        .bind(aid_s)
        .bind(aid_s)
        .bind(aid_y)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 戦役1: 無所属A(1) -> 保護P(2)、宗主S(3) が自動参戦後に同盟脱退
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_as = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    // 戦役2: 現役敵X(5) -> 現役同盟Y(6)
    let war_xy = crate::db::wars::declare_at_tick(&mut tx, 1, 5, 6, &now, 1)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,1,4)")
        .bind(war_as)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO campaign_history(season_id,war_id,at,entrant,entrants,attack_key,defense_key,round,peak,world)
         VALUES(1,?,?,1,'[1]',1,2,1,2,0)",
    )
    .bind(war_as)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=3")
        .execute(&pool)
        .await
        .unwrap();

    let ev_cnt_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_events WHERE war_id=?")
        .bind(war_as)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(ev_cnt_before >= 1, "移行前に履歴が存在すること");

    // 戦役1の旧 v27 では (1, 3) が seat IS NOT NULL で誤って war_joint に入る
    let old_joint_as: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=1 AND faction_b=3)",
    )
    .bind(war_as)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(old_joint_as, "移行前の v27 再現確認: A-S が誤って一括停戦扱い");

    // v27 -> 最新版移行実行
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);

    // 既存戦役・待機・履歴データが保持されていること
    let camp_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaigns WHERE id IN (?, ?)")
        .bind(war_as)
        .bind(war_xy)
        .fetch_one(&pool)
        .await
        .unwrap();
    let wait_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=4")
        .bind(war_as)
        .fetch_one(&pool)
        .await
        .unwrap();
    let ev_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM campaign_events WHERE war_id=?")
        .bind(war_as)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((camp_cnt, wait_cnt, ev_cnt), (2, 1, ev_cnt_before));

    // A-S は個別停戦可能（war_joint 外）、X-Y は引き続き一括停戦対象（war_joint 内）
    let new_joint_as: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=1 AND faction_b=3)",
    )
    .bind(war_as)
    .fetch_one(&pool)
    .await
    .unwrap();
    let new_joint_xy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=5 AND faction_b=6)",
    )
    .bind(war_xy)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!new_joint_as, "同盟脱退後の宗主国 A-S は個別停戦できるよう war_joint から外れること");
    assert!(new_joint_xy, "現役同盟席 X-Y の一括停戦判定は維持されること");

    // S の war_roster.representative は本人のまま維持される（後発侵略国への防衛資格）
    let s_rep: Option<i64> = sqlx::query_scalar(
        "SELECT representative FROM war_roster WHERE war_id=? AND fid=3",
    )
    .bind(war_as)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(s_rep, Some(3));
}

#[tokio::test]
async fn migrate_v28_excludes_expired_seats_from_war_joint_and_preserves_full_history() {
    let pool = init_memory_db().await.unwrap();
    // v28 相当の旧 war_joint ビュー（seat_expired を除外しない版）へ戻す
    sqlx::query("DROP VIEW IF EXISTS war_joint")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE VIEW war_joint AS SELECT w.war_id,w.faction_a,w.faction_b,
           a.representative rep_a,b.representative rep_b
           FROM diplomacy_wars w JOIN war_roster a ON a.war_id=w.war_id AND a.fid=w.faction_a
           JOIN war_roster b ON b.war_id=w.war_id AND b.fid=w.faction_b
           WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
             AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("PRAGMA user_version = 28")
        .execute(&pool)
        .await
        .unwrap();

    let now = crate::db::now_rfc3339();
    for (fid, name) in [
        (1i64, "攻撃A"),
        (2i64, "保護P"),
        (3i64, "宗主S"),
        (4i64, "同盟員T"),
        (5i64, "無所属敵X"),
    ] {
        sqlx::query(
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,territory_count,core_count,is_extinct,ever_had_territory,created_at)
             VALUES(?,1,?,?,0,1,1,0,1,?)",
        )
        .bind(fid)
        .bind(name)
        .bind(fid)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let att_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'攻撃同盟',10) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    let def_aid: i64 = sqlx::query_scalar("INSERT INTO alliances(season_id,name,color_id) VALUES(1,'防衛同盟',11) RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,1,1),(1,?,3,1),(1,?,4,0)")
        .bind(att_aid)
        .bind(def_aid)
        .bind(def_aid)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let war_id = crate::db::wars::declare_at_tick(&mut tx, 1, 1, 2, &now, 1)
        .await
        .unwrap();
    sqlx::query("UPDATE war_members SET joined=1 WHERE war_id=? AND fid=4")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id) VALUES(1,1,4,1,?,?)")
        .bind(&now)
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    // 戦役2: 開戦時から無所属の X(5) と 現役同盟 T(4) の正当な一括停戦対象
    let war_solo = crate::db::wars::declare_at_tick(&mut tx, 1, 5, 4, &now, 1)
        .await
        .unwrap();
    sqlx::query("INSERT INTO war_wait(war_id,attacker,defender) VALUES(?,1,3)")
        .bind(war_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO campaign_history(season_id,war_id,at,entrant,entrants,attack_key,defense_key,round,peak,world)
         VALUES(1,?,?,1,'[1,3,4]',-1,-2,2,3,0)",
    )
    .bind(war_id)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // S(3) が防衛同盟を脱退（A(1) は攻撃同盟に在籍中）
    sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=3")
        .execute(&pool)
        .await
        .unwrap();

    // 移行前の履歴全行（ID・内容）と旧 v28 の誤った war_joint 判定を記録
    let hist_before: Vec<(i64, i64, String, Option<i64>, Option<String>, i64, i64, i64, i64, i64)> =
        sqlx::query_as(
            "SELECT id, season_id, at, entrant, entrants, attack_key, defense_key, round, peak, world
             FROM campaign_history ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
    let old_joint_as: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=1 AND faction_b=3)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(old_joint_as, "移行前の旧 v28 では A-S が誤って一括停戦扱い");

    // v28 -> 最新版移行
    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(version >= 29);

    let hist_after: Vec<(i64, i64, String, Option<i64>, Option<String>, i64, i64, i64, i64, i64)> =
        sqlx::query_as(
            "SELECT id, season_id, at, entrant, entrants, attack_key, defense_key, round, peak, world
             FROM campaign_history ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(hist_after, hist_before, "履歴全行のIDと内容が移行前後で一致すること");

    // 脱退済み S との A-S は war_joint 外、現役 A-T と開戦時無所属 X-T は war_joint 内
    let new_joint_as: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=1 AND faction_b=3)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let new_joint_at: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=1 AND faction_b=4)",
    )
    .bind(war_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let new_joint_xt: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_joint WHERE war_id=? AND faction_a=4 AND faction_b=5)",
    )
    .bind(war_solo)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!new_joint_as);
    assert!(new_joint_at);
    assert!(new_joint_xt);

    // S(3) が防衛同盟へ再加盟しても、失効した旧席由来の war_wait(1,3) は一括停戦発効で削除されない
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,3,0)")
        .bind(def_aid)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
    let ended = crate::db::ceasefires::end_joint_at_tick(&mut tx, 1, war_id, 5, &now, 2)
        .await
        .unwrap();
    assert!(ended);
    tx.commit().await.unwrap();

    let remaining_wars: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE war_id=? ORDER BY faction_a, faction_b",
    )
    .bind(war_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_wars, vec![(1, 3)], "A-T と開戦時無所属の A-P だけ終了し、脱退済み S との A-S は継続すること");
    let wait_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=3")
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(wait_left, 1, "失効した旧席由来の待機は再加盟後も代表ID一致で消えないこと");
}

#[tokio::test]
async fn migrate_v25_adds_development_and_faction_points_schema() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE cell_development_chunks",
        "DROP TABLE point_transfer_proposals",
        "ALTER TABLE factions DROP COLUMN points",
        "ALTER TABLE factions DROP COLUMN ap_grant_cooldown_ticks",
        "PRAGMA user_version = 25",
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at)
         VALUES (1, '旧勢力', 1, 1, '2026-01-01T00:00:00Z')",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 移行の冪等性を検証するため2回実行する
    create_schema(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(version >= 31);

    let (points, cd): (i64, i64) = sqlx::query_as(
        "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE season_id = 1 AND name = '旧勢力'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((points, cd), (0, 0));

    // v31 では負残高を保存できること
    sqlx::query("UPDATE factions SET points = -42 WHERE season_id = 1 AND name = '旧勢力'")
        .execute(&pool)
        .await
        .unwrap();
    let neg_points: i64 = sqlx::query_scalar(
        "SELECT points FROM factions WHERE season_id = 1 AND name = '旧勢力'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(neg_points, -42);

    // v31 必須テーブルが欠落していれば検証エラーになること
    sqlx::query("DROP TABLE cell_development_chunks")
        .execute(&pool)
        .await
        .unwrap();
    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(
        err.contains("table:cell_development_chunks"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn migrate_v26_to_v27_protects_point_transfer_terms_from_older_schema() {
    let pool = init_memory_db().await.unwrap();
    // 賠償条件＋割譲を予約した v30 DB が旧版（上限26/29）では拒否されること
    sqlx::query(
        "INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick, terms_json)
         VALUES (1, 0, 1, 2, 1, '[{\"kind\":\"cession\",\"from_faction_id\":1,\"to_faction_id\":2,\"spans\":[[5,8,8]],\"cell_count\":1,\"core_count\":0,\"bbox\":[8,5,8,5]},{\"kind\":\"point_transfer\",\"from_faction_id\":1,\"to_faction_id\":2,\"amount\":10}]')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(version >= 30);
    assert!(
        version > 29,
        "v30 DB must exceed v29 supported schema limit so older binaries refuse to open it"
    );

    // v29 DB からの移行は既存データを保ったまま最新スキーマへ上がる
    sqlx::query("PRAGMA user_version = 29")
        .execute(&pool)
        .await
        .unwrap();
    create_schema(&pool).await.unwrap();
    let migrated_ver: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(migrated_ver, SCHEMA_VERSION);
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 1);
}

#[tokio::test]
async fn migrate_v27_to_v28_creates_point_mutation_ops_table() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("DROP TABLE point_mutation_ops")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 29")
        .execute(&pool)
        .await
        .unwrap();

    create_schema(&pool).await.unwrap();
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(version >= 30);

    sqlx::query("DROP TABLE point_mutation_ops")
        .execute(&pool)
        .await
        .unwrap();
    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(
        err.contains("table:point_mutation_ops"),
        "unexpected err: {err}"
    );
}

#[tokio::test]
async fn migrate_v30_to_v31_rebuilds_factions_resets_dev_and_points_and_migrates_settings() {
    use crate::board::Cell;

    let pool = init_memory_db().await.unwrap();
    // テストDBを v30 構造へ戻す
    for sql in [
        "DROP TABLE factions",
        r#"
        CREATE TABLE factions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            color_id INTEGER NOT NULL,
            leader_user_id INTEGER NOT NULL,
            initial_core_used INTEGER NOT NULL DEFAULT 0,
            territory_count INTEGER NOT NULL DEFAULT 0,
            core_count INTEGER NOT NULL DEFAULT 0,
            is_extinct INTEGER NOT NULL DEFAULT 0,
            ever_had_territory INTEGER NOT NULL DEFAULT 0,
            allow_auto_paint INTEGER NOT NULL DEFAULT 1,
            allow_member_declare_war INTEGER NOT NULL DEFAULT 0,
            allow_member_recolor INTEGER NOT NULL DEFAULT 1,
            join_policy INTEGER NOT NULL DEFAULT 0,
            protection_remaining_ticks INTEGER NOT NULL DEFAULT 0,
            points INTEGER NOT NULL DEFAULT 0 CHECK (points >= 0),
            points_per_tick INTEGER NOT NULL DEFAULT 0 CHECK (points_per_tick >= 0),
            ap_grant_cooldown_ticks INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0),
            created_at TEXT NOT NULL,
            UNIQUE (season_id, name),
            UNIQUE (season_id, color_id)
        )
        "#,
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, points, points_per_tick, ap_grant_cooldown_ticks, created_at)
         VALUES (10, 1, 'Alpha', 1, 1, 2, 1, 1, 123456, 99, 7, '2026-01-01T00:00:00Z'),
                (11, 1, 'Beta', 2, 2, 1, 1, 1, 500, 10, 0, '2026-01-01T00:00:00Z'),
                (12, 0, 'OldSeason', 1, 3, 1, 1, 1, 999, 5, 0, '2025-12-01T00:00:00Z')",
        "UPDATE sqlite_sequence SET seq = 50 WHERE name = 'factions'",
        "CREATE TRIGGER remove_alliance_faction AFTER DELETE ON factions BEGIN
           DELETE FROM alliance_invites WHERE season_id=OLD.season_id AND faction_id=OLD.id;
           DELETE FROM alliance_members WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "CREATE TRIGGER remove_applicant AFTER DELETE ON factions BEGIN
           DELETE FROM alliance_requests WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "CREATE TRIGGER remove_protectorate_faction AFTER DELETE ON factions BEGIN
           DELETE FROM protectorate_proposals WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
           DELETE FROM protectorates WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
           DELETE FROM protectorate_cooldowns WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'Union', 1)",
        "INSERT INTO alliance_members (season_id, alliance_id, faction_id, designated) VALUES (1, 1, 11, 0)",
        "INSERT INTO alliance_requests (season_id, alliance_id, faction_id) VALUES (1, 1, 11)",
        "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at) VALUES (1, 10, 11, '2026-01-01T00:00:00Z')",
        "INSERT INTO campaigns (id, season_id, origin, target, started_at) VALUES (1, 1, 10, 11, '2026-01-01T00:00:00Z')",
        "INSERT INTO war_members (war_id, fid, name, attacking, joined) VALUES (1, 10, 'Alpha', 1, 1), (1, 11, 'Beta', 0, 1)",
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at, war_id, attacker_faction_id) VALUES (1, 10, 11, '2026-01-01T00:00:00Z', 1, 10)",
        "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) VALUES (1, 2, 10, 4)",
        "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 0, 2, 2, X'01', '2026-01-01T00:00:00Z')",
        "PRAGMA user_version = 30",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 進行中シーズン1と過去シーズン0の正規実寸マップメタ・チャンクデータ（250x250、5x5=25チャンク）
    let chunk_bytes = crate::board::CHUNK_BYTE_LEN;
    let chunk_cells = crate::board::CHUNK_CELL_COUNT;
    let empty_chunk = vec![0u8; chunk_bytes];
    let mut chunk0 = vec![0u8; chunk_bytes];
    let mut c_core = Cell { terrain: 1, color_id: 1, layers: 2, flags: 0, faction_id: 10, old_core_faction: 0 };
    c_core.set_core(true);
    let c_occ = Cell { terrain: 1, color_id: 1, layers: 1, flags: 0, faction_id: 10, old_core_faction: 0 };
    let mut c_neutral_hist = Cell { terrain: 1, color_id: 0, layers: 0, flags: 0, faction_id: 0, old_core_faction: 11 };
    c_neutral_hist.set_old_core_ttl(9);
    let c_sea = Cell::default();
    for (i, c) in [c_core, c_occ, c_neutral_hist, c_sea].into_iter().enumerate() {
        chunk0[i * 8..i * 8 + 8].copy_from_slice(&c.to_le_bytes());
    }
    sqlx::query(
        "INSERT INTO season_map_meta (season_id, board_width, board_height, land_ratio_pct, continent_ratio_pct, seed, updated_at)
         VALUES (1, 250, 250, 50, 80, 1, '2026'), (0, 250, 250, 50, 80, 1, '2025')",
    )
    .execute(&pool)
    .await
    .unwrap();
    for cid in 0..25i64 {
        let data = if cid == 0 { &chunk0 } else { &empty_chunk };
        sqlx::query("INSERT INTO chunks (season_id, chunk_id, data, updated_at) VALUES (1, ?, ?, '2026'), (0, ?, ?, '2025')")
            .bind(cid)
            .bind(data)
            .bind(cid)
            .bind(data)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut dev_init_s1 = vec![0u8; chunk_cells];
    dev_init_s1[..4].copy_from_slice(&[4, 3, 2, 1]);
    let mut dev_init_s0 = vec![0u8; chunk_cells];
    dev_init_s0[..4].copy_from_slice(&[4, 4, 0, 0]);
    sqlx::query("INSERT INTO cell_development_chunks (season_id, chunk_id, data, updated_at) VALUES (1, 0, ?, '2026'), (0, 0, ?, '2025')")
        .bind(&dev_init_s1)
        .bind(&dev_init_s0)
        .execute(&pool)
        .await
        .unwrap();

    // 旧設定（維持すべき項目と、更新・削除すべき項目を混在させる）
    let old_rules = serde_json::json!({
        "max_layers": 5,
        "initial_core_quota": 5,
        "assimilation_required_ticks": 7,
        "assimilation_max_distance": 10,
        "overseas_assimilation_max_distance": 12,
        "old_core_ttl_ticks": 13,
        "encirclement_capture_ticks": 6,
        "protectorate_ap_tribute_pct": 20,
        "point_ap_grant_cooldown_ticks": 14,
        "point_ap_grant_cost_per_member_ap": 10,
        "point_ap_grant_max_ap": 100,
        "max_development": 100
    });
    let old_cost = serde_json::json!({
        "claim_cost": 3,
        "dev_ap_base_cost": 1,
        "dev_ap_cost_step": 10,
        "dev_ap_cost_increment": 1
    });
    for (k, v) in [
        ("last_active_season_id", "1".to_string()),
        ("game_rules", old_rules.to_string()),
        ("cost_config", old_cost.to_string()),
    ] {
        sqlx::query(
            "INSERT INTO game_settings (key, value, updated_at) VALUES (?, ?, '2026')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(k)
        .bind(v)
        .execute(&pool)
        .await
        .unwrap();
    }

    // 移行実行
    create_schema(&pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap(),
        SCHEMA_VERSION
    );

    // points_per_tick が削除されていること
    let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('factions')")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(!cols.iter().any(|c| c == "points_per_tick"));

    // 全勢力の残高が0にリセットされ、CDは維持されること
    let rows: Vec<(i64, i64, i64)> =
        sqlx::query_as("SELECT id, points, ap_grant_cooldown_ticks FROM factions ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows, vec![(10, 0, 7), (11, 0, 0), (12, 0, 0)]);

    // sqlite_sequence が維持されていること
    let seq: i64 = sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'factions'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(seq, 50);

    // 進行中シーズン1の開発度が領有1・空き地/海0になり、過去シーズン0は維持されること
    let dev_s1: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM cell_development_chunks WHERE season_id = 1 AND chunk_id = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    let dev_s0: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM cell_development_chunks WHERE season_id = 0 AND chunk_id = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(dev_s1.len(), chunk_cells);
    assert_eq!(dev_s0.len(), chunk_cells);
    assert_eq!(&dev_s1[..4], &[1, 1, 0, 0]);
    assert!(dev_s1[4..].iter().all(|&v| v == 0));
    assert_eq!(&dev_s0[..4], &[4, 4, 0, 0]);

    // chunks(旧中核履歴含む)・cell_encirclement・timelapse_frames が保持されること
    let saved_chunk: Vec<u8> =
        sqlx::query_scalar("SELECT data FROM chunks WHERE season_id = 1 AND chunk_id = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    let restored_neutral = Cell::from_le_bytes(saved_chunk[16..24].try_into().unwrap());
    assert_eq!(restored_neutral.old_core_faction, 11);
    assert_eq!(restored_neutral.old_core_ttl(), 9);
    let enc_ticks: i64 = sqlx::query_scalar("SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = 2")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(enc_ticks, 4);
    let tl_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames WHERE season_id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tl_count, 1);

    // 設定移行の確認
    let new_rules: serde_json::Value = serde_json::from_str(
        &sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'game_rules'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(new_rules["max_development"], 5);
    assert_eq!(new_rules["dev1_core_point_income"], 10);
    assert_eq!(new_rules["occupied_base_upkeep"], 1);
    assert_eq!(new_rules["point_settlement_interval_ticks"], 10);
    assert_eq!(new_rules["point_ap_refill_all_cost"], 100000);
    assert_eq!(new_rules["supply_cut_abandon_ticks"], 10);
    assert_eq!(new_rules["protectorate_point_tribute_pct"], 50);
    assert!(new_rules.get("point_ap_grant_cost_per_member_ap").is_none());
    assert!(new_rules.get("point_ap_grant_max_ap").is_none());
    assert!(new_rules.get("protectorate_ap_tribute_pct").is_none());
    assert_eq!(new_rules["assimilation_required_ticks"], 7);
    assert_eq!(new_rules["old_core_ttl_ticks"], 13);
    assert_eq!(new_rules["encirclement_capture_ticks"], 6);
    assert_eq!(new_rules["point_ap_grant_cooldown_ticks"], 14);

    let new_cost: serde_json::Value = serde_json::from_str(
        &sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'cost_config'")
            .fetch_one(&pool)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(new_cost["claim_cost"], 3);
    assert_eq!(new_cost["dev_ap_base_cost"], 100);
    assert!(new_cost.get("dev_ap_cost_step").is_none());
    assert!(new_cost.get("dev_ap_cost_increment").is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'point_settlement_elapsed_ticks'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "0"
    );

    // war_roster / war_joint ビューと退避・再作成トリガがすべて存在・機能すること
    let trigger_names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name IN (
            'archive_group_member', 'invalidate_joint_offer', 'invalidate_leaving_pair', 'invalidate_war_offers',
            'remove_alliance_faction', 'remove_applicant', 'remove_protectorate_faction'
        ) ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        trigger_names,
        vec![
            "archive_group_member",
            "invalidate_joint_offer",
            "invalidate_leaving_pair",
            "invalidate_war_offers",
            "remove_alliance_faction",
            "remove_applicant",
            "remove_protectorate_faction",
        ]
    );
    let roster_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_roster")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(roster_cnt, 2);
    let _joint_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_joint")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM factions WHERE id = 11")
        .execute(&pool)
        .await
        .unwrap();
    let rem_am: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alliance_members WHERE faction_id = 11")
        .fetch_one(&pool)
        .await
        .unwrap();
    let rem_ar: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alliance_requests WHERE faction_id = 11")
        .fetch_one(&pool)
        .await
        .unwrap();
    let rem_pr: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorates WHERE protectorate_faction_id = 11")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((rem_am, rem_ar, rem_pr), (0, 0, 0));

    // 移行後の再開発・負残高・決算経過Tickが再起動（再create_schema）で戻らないこと
    sqlx::query("UPDATE factions SET points = -500 WHERE id = 10")
        .execute(&pool)
        .await
        .unwrap();
    let mut dev_redev = vec![0u8; chunk_cells];
    dev_redev[..4].copy_from_slice(&[3, 1, 0, 0]);
    sqlx::query("UPDATE cell_development_chunks SET data = ? WHERE season_id = 1 AND chunk_id = 0")
        .bind(&dev_redev)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE game_settings SET value = '7' WHERE key = 'point_settlement_elapsed_ticks'")
        .execute(&pool)
        .await
        .unwrap();
    create_schema(&pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT points FROM factions WHERE id = 10")
            .fetch_one(&pool)
            .await
            .unwrap(),
        -500
    );
    assert_eq!(
        sqlx::query_scalar::<_, Vec<u8>>("SELECT data FROM cell_development_chunks WHERE season_id = 1 AND chunk_id = 0")
            .fetch_one(&pool)
            .await
            .unwrap(),
        dev_redev
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'point_settlement_elapsed_ticks'")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "7"
    );
}

#[tokio::test]
async fn migrate_v31_invalid_game_rules_json_rolls_back() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "DROP TABLE factions",
        r#"
        CREATE TABLE factions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            color_id INTEGER NOT NULL,
            leader_user_id INTEGER NOT NULL,
            initial_core_used INTEGER NOT NULL DEFAULT 0,
            territory_count INTEGER NOT NULL DEFAULT 0,
            core_count INTEGER NOT NULL DEFAULT 0,
            is_extinct INTEGER NOT NULL DEFAULT 0,
            ever_had_territory INTEGER NOT NULL DEFAULT 0,
            allow_auto_paint INTEGER NOT NULL DEFAULT 1,
            allow_member_declare_war INTEGER NOT NULL DEFAULT 0,
            allow_member_recolor INTEGER NOT NULL DEFAULT 1,
            join_policy INTEGER NOT NULL DEFAULT 0,
            protection_remaining_ticks INTEGER NOT NULL DEFAULT 0,
            points INTEGER NOT NULL DEFAULT 0 CHECK (points >= 0),
            points_per_tick INTEGER NOT NULL DEFAULT 0 CHECK (points_per_tick >= 0),
            ap_grant_cooldown_ticks INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0),
            created_at TEXT NOT NULL,
            UNIQUE (season_id, name),
            UNIQUE (season_id, color_id)
        )
        "#,
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, points, points_per_tick, created_at)
         VALUES (1, 1, 'Alpha', 1, 1, 777, 12, '2026-01-01T00:00:00Z')",
        "CREATE TRIGGER remove_alliance_faction AFTER DELETE ON factions BEGIN
           DELETE FROM alliance_invites WHERE season_id=OLD.season_id AND faction_id=OLD.id;
           DELETE FROM alliance_members WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "CREATE TRIGGER remove_applicant AFTER DELETE ON factions BEGIN
           DELETE FROM alliance_requests WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "CREATE TRIGGER remove_protectorate_faction AFTER DELETE ON factions BEGIN
           DELETE FROM protectorate_proposals WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
           DELETE FROM protectorates WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
           DELETE FROM protectorate_cooldowns WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "UPDATE game_settings SET value = '{broken' WHERE key = 'game_rules'",
        "PRAGMA user_version = 30",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    let err = create_schema(&pool).await.unwrap_err().to_string();
    assert!(err.contains("game_rules"), "unexpected err: {err}");

    assert_eq!(
        sqlx::query_scalar::<_, i64>("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap(),
        30
    );
    let (pts, ppt): (i64, i64) =
        sqlx::query_as("SELECT points, points_per_tick FROM factions WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((pts, ppt), (777, 12));
}

#[tokio::test]
async fn migrate_v31_corrupted_board_rolls_back_without_resetting_points_or_dev() {
    use crate::board::Cell;

    let valid_chunk = vec![0u8; crate::board::CHUNK_BYTE_LEN];
    let mut chunk_101_layers = vec![0u8; crate::board::CHUNK_BYTE_LEN];
    let bad_cell = Cell {
        terrain: 1,
        color_id: 1,
        layers: crate::board::MAX_LAYERS_LIMIT + 1,
        flags: 0,
        faction_id: 1,
        old_core_faction: 0,
    };
    chunk_101_layers[..8].copy_from_slice(&bad_cell.to_le_bytes());

    let full_chunks = || -> Vec<(i64, Vec<u8>)> {
        (0..25i64).map(|cid| (cid, valid_chunk.clone())).collect()
    };

    let mut short_chunks = full_chunks();
    short_chunks[0].1.truncate(crate::board::CHUNK_BYTE_LEN - 8);

    let mut missing_chunks = full_chunks();
    missing_chunks.pop();

    let mut invalid_id_chunks = full_chunks();
    invalid_id_chunks[24].0 = 25;

    let mut layers_101_chunks = full_chunks();
    layers_101_chunks[0].1 = chunk_101_layers;

    let cases: Vec<(&str, Option<(i64, i64, i64)>, Vec<(i64, Vec<u8>)>)> = vec![
        ("short_by_one_cell", Some((250, 250, 50)), short_chunks),
        ("missing_chunk", Some((250, 250, 50)), missing_chunks),
        ("invalid_chunk_id", Some((250, 250, 50)), invalid_id_chunks),
        ("missing_map_meta", None, full_chunks()),
        ("missing_meta_and_all_chunks", None, vec![]),
        ("invalid_cell_layers_101", Some((250, 250, 50)), layers_101_chunks),
        ("invalid_map_meta_land_ratio", Some((250, 250, 999)), full_chunks()),
    ];

    for (label, meta, chunks) in cases {
        let pool = init_memory_db().await.unwrap();
        for sql in [
            "DROP TABLE factions",
            r#"
            CREATE TABLE factions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                color_id INTEGER NOT NULL,
                leader_user_id INTEGER NOT NULL,
                initial_core_used INTEGER NOT NULL DEFAULT 0,
                territory_count INTEGER NOT NULL DEFAULT 0,
                core_count INTEGER NOT NULL DEFAULT 0,
                is_extinct INTEGER NOT NULL DEFAULT 0,
                ever_had_territory INTEGER NOT NULL DEFAULT 0,
                allow_auto_paint INTEGER NOT NULL DEFAULT 1,
                allow_member_declare_war INTEGER NOT NULL DEFAULT 0,
                allow_member_recolor INTEGER NOT NULL DEFAULT 1,
                join_policy INTEGER NOT NULL DEFAULT 0,
                protection_remaining_ticks INTEGER NOT NULL DEFAULT 0,
                points INTEGER NOT NULL DEFAULT 0 CHECK (points >= 0),
                points_per_tick INTEGER NOT NULL DEFAULT 0 CHECK (points_per_tick >= 0),
                ap_grant_cooldown_ticks INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0),
                created_at TEXT NOT NULL,
                UNIQUE (season_id, name),
                UNIQUE (season_id, color_id)
            )
            "#,
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, points, points_per_tick, created_at)
             VALUES (1, 1, 'Alpha', 1, 1, 777, 12, '2026-01-01T00:00:00Z')",
            "INSERT INTO cell_encirclement (season_id, cell_idx, owner_faction_id, ticks) VALUES (1, 2, 1, 4)",
            "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (1, 0, 50, 50, X'01', '2026-01-01T00:00:00Z')",
            "INSERT INTO game_settings (key, value, updated_at) VALUES ('last_active_season_id', '1', '2026')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            "INSERT INTO game_settings (key, value, updated_at) VALUES ('game_rules', '{\"max_development\":100}', '2026')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            "PRAGMA user_version = 30",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        if let Some((w, h, land_ratio)) = meta {
            sqlx::query(
                "INSERT INTO season_map_meta (season_id, board_width, board_height, land_ratio_pct, continent_ratio_pct, seed, updated_at)
                 VALUES (1, ?, ?, ?, 80, 1, '2026')",
            )
            .bind(w)
            .bind(h)
            .bind(land_ratio)
            .execute(&pool)
            .await
            .unwrap();
        }
        for (cid, data) in chunks {
            sqlx::query("INSERT INTO chunks (season_id, chunk_id, data, updated_at) VALUES (1, ?, ?, '2026')")
                .bind(cid)
                .bind(data)
                .execute(&pool)
                .await
                .unwrap();
        }
        let dev_before = vec![4u8; crate::board::CHUNK_CELL_COUNT];
        sqlx::query("INSERT INTO cell_development_chunks (season_id, chunk_id, data, updated_at) VALUES (1, 0, ?, '2026')")
            .bind(&dev_before)
            .execute(&pool)
            .await
            .unwrap();

        let err = create_schema(&pool)
            .await
            .expect_err(&format!("case {label} must fail"));
        assert!(!err.to_string().is_empty(), "case {label}");

        assert_eq!(
            sqlx::query_scalar::<_, i64>("PRAGMA user_version")
                .fetch_one(&pool)
                .await
                .unwrap(),
            30,
            "case {label}: version must remain 30"
        );
        let (pts, ppt): (i64, i64) =
            sqlx::query_as("SELECT points, points_per_tick FROM factions WHERE id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((pts, ppt), (777, 12), "case {label}: points/ppt must be unchanged");
        let dev_after: Vec<u8> =
            sqlx::query_scalar("SELECT data FROM cell_development_chunks WHERE season_id = 1 AND chunk_id = 0")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(dev_after, dev_before, "case {label}: dev must be unchanged");
        let rules_after: String =
            sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'game_rules'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rules_after, "{\"max_development\":100}", "case {label}: rules must be unchanged");
        let enc_ticks: i64 =
            sqlx::query_scalar("SELECT ticks FROM cell_encirclement WHERE season_id = 1 AND cell_idx = 2")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(enc_ticks, 4, "case {label}: encirclement must be unchanged");
        let tl_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames WHERE season_id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(tl_count, 1, "case {label}: timelapse must be unchanged");
    }
}

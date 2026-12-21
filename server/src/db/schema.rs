use super::begin_immediate;
use sqlx::{SqliteConnection, SqlitePool};

const REQUIRED_BASE_TABLES: &[&str] = &[
    "season_map_meta",
    "chunks",
    "cell_painter_chunks",
    "cell_encirclement",
    "users",
    "sessions",
    "admin_sessions",
    "game_settings",
    "player_logs",
    "timelapse_frames",
    "timelapse_faction_names",
    "faction_history",
    "factions",
    "faction_members",
    "faction_join_requests",
    "faction_create_cooldowns",
    "faction_join_request_cooldowns",
    "diplomacy_wars",
    "ceasefire_proposals",
    "diplomacy_truces",
    "cession_proposals",
    "push_subscriptions",
    "user_notifications",
    "timelapse_archives",
    "alliances",
    "alliance_members",
    "alliance_invites",
    "campaigns",
    "war_members",
    "war_wait",
    "war_offers",
    "alliance_cooldowns",
];

const REQUIRED_BASE_VIEWS: &[&str] = &["war_roster", "war_joint"];

async fn validate_existing_db_structure(
    conn: &mut SqliteConnection,
    version: i64,
) -> Result<(), sqlx::Error> {
    let existing_objects: std::collections::HashSet<(String, String)> = sqlx::query_as(
        "SELECT type, name FROM sqlite_master WHERE type IN ('table', 'view', 'trigger')",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();

    let mut missing: Vec<String> = Vec::new();
    for &table in REQUIRED_BASE_TABLES {
        if !existing_objects.contains(&("table".to_string(), table.to_string())) {
            missing.push(format!("table:{table}"));
        }
    }
    for &view in REQUIRED_BASE_VIEWS {
        if !existing_objects.contains(&("view".to_string(), view.to_string())) {
            missing.push(format!("view:{view}"));
        }
    }
    if version >= 1 && !existing_objects.contains(&("table".to_string(), "membership_clock".to_string())) {
        missing.push("table:membership_clock".to_string());
    }
    if version >= 4 {
        for table in ["ceasefire_schedules", "ceasefire_cooldowns"] {
            if !existing_objects.contains(&("table".to_string(), table.to_string())) {
                missing.push(format!("table:{table}"));
            }
        }
    }
    if version >= 5 && !existing_objects.contains(&("table".to_string(), "account_access_stats".to_string())) {
        missing.push("table:account_access_stats".to_string());
    }

    if version >= 9 {
        for table in ["timelapse_pending_captures", "timelapse_faction_colors"] {
            if !existing_objects.contains(&("table".to_string(), table.to_string())) {
                missing.push(format!("table:{table}"));
            }
        }
    }
    if version >= 13 && !existing_objects.contains(&("table".to_string(), "admin_ap_grant_ops".to_string())) {
        missing.push("table:admin_ap_grant_ops".to_string());
    }

    if version >= 16 {
        for (kind, name) in [("table", "alliance_requests"), ("trigger", "remove_applicant"),
                             ("trigger", "remove_alliance_requests")] {
            if !existing_objects.contains(&(kind.to_string(), name.to_string())) {
                missing.push(format!("{kind}:{name}"));
            }
        }
    }
    if version >= 17 {
        for table in ["admin_seed_factions_ops", "admin_timelapse_capture_ops"] {
            if !existing_objects.contains(&("table".to_string(), table.to_string())) {
                missing.push(format!("table:{table}"));
            }
        }
    }
    if version >= 19 && !existing_objects.contains(&("table".to_string(), "campaign_history".to_string())) {
        missing.push("table:campaign_history".to_string());
    }
    if version >= 20 {
        for (kind, name) in [("table", "campaign_groups"), ("trigger", "archive_group_member"),
                            ("view", "campaign_events")] {
            if !existing_objects.contains(&(kind.to_string(), name.to_string())) {
                missing.push(format!("{kind}:{name}"));
            }
        }
    }
    if version >= 22 && !existing_objects.contains(&("table".to_string(), "timelapse_alliances".to_string())) {
        missing.push("table:timelapse_alliances".to_string());
    }
    if version >= 23 {
        for table in ["timelapse_diplomacy_snapshots", "timelapse_events"] {
            if !existing_objects.contains(&("table".to_string(), table.to_string())) {
                missing.push(format!("table:{table}"));
            }
        }
    }
    if version >= 24 {
        for (kind, name) in [
            ("table", "protectorates"),
            ("table", "protectorate_proposals"),
            ("table", "protectorate_cooldowns"),
            ("trigger", "remove_protectorate_faction"),
            ("trigger", "invalidate_protectorate_wait"),
        ] {
            if !existing_objects.contains(&(kind.to_string(), name.to_string())) {
                missing.push(format!("{kind}:{name}"));
            }
        }
    }
    if version >= 30 {
        for table in [
            "cell_development_chunks",
            "point_transfer_proposals",
            "point_mutation_ops",
        ] {
            if !existing_objects.contains(&("table".to_string(), table.to_string())) {
                missing.push(format!("table:{table}"));
            }
        }
    }
    if !missing.is_empty() {
        return Err(sqlx::Error::Protocol(format!(
            "DBの必須構造が不足しています (user_version={version}, missing={})。SEIRYOKUZU_DB_PATH に正常なDBまたは新規DBのパスを指定してください",
            missing.join(", ")
        )));
    }

    let mut required_columns: Vec<(&str, &str)> = Vec::new();
    if version >= 1 {
        required_columns.push(("faction_members", "joined_tick"));
    }
    if version >= 4 {
        required_columns.extend([
            ("ceasefire_proposals", "expires_tick"),
            ("ceasefire_proposals", "effective_tick"),
            ("war_offers", "expires_tick"),
            ("war_offers", "effective_tick"),
        ]);
    }
    if version >= 6 {
        required_columns.push(("push_subscriptions", "session_token"));
    }
    // v8 は撮影キューがない系統もある。両系統で移行済みの v9 から必須とする。
    if version >= 9 {
        for (table, columns) in [
            ("timelapse_pending_captures", &[
                "id", "season_id", "map_generation", "capture_seq", "tick_number",
                "board_width", "board_height", "snapshot_gz", "faction_names_json",
                "faction_colors_json", "max_layers", "assimilation_required_ticks", "created_at",
            ][..]),
            ("timelapse_faction_colors", &["season_id", "frame_id", "faction_id", "color_id"]),
            ("timelapse_frames", &[
                "id", "season_id", "tick_number", "board_width", "board_height", "snapshot_gz",
                "encoding", "keyframe_id", "max_layers", "assimilation_required_ticks", "created_at",
            ]),
            ("timelapse_faction_names", &["season_id", "frame_id", "faction_id", "name"]),
        ] {
            required_columns.extend(columns.iter().map(|&column| (table, column)));
        }
    }
    if version >= 10 {
        required_columns.push(("timelapse_frames", "content_hash"));
    }
    if version >= 19 {
        required_columns.push(("timelapse_pending_captures", "alliances_json"));
        for column in ["season_id", "frame_id", "alliances_json"] {
            required_columns.push(("timelapse_alliances", column));
        }
    }
    if version >= 13 {
        for column in [
            "operation_id",
            "admin_id",
            "target_user_id",
            "mode",
            "amount",
            "response_json",
            "created_at_unix",
        ] {
            required_columns.push(("admin_ap_grant_ops", column));
        }
    }
    if version >= 15 {
        required_columns.push(("season_map_meta", "max_lake_area_pct"));
    }
    if version >= 16 {
        for column in ["id", "season_id", "alliance_id", "faction_id"] {
            required_columns.push(("alliance_requests", column));
        }
    }
    if version >= 17 {
        for column in [
            "operation_id",
            "admin_id",
            "season_id",
            "entity_generation",
            "request_hash",
            "response_json",
            "created_at_unix",
        ] {
            required_columns.push(("admin_seed_factions_ops", column));
        }
        for column in [
            "operation_id",
            "admin_id",
            "season_id",
            "entity_generation",
            "tick_number",
            "frame_id",
            "created_at_unix",
        ] {
            required_columns.push(("admin_timelapse_capture_ops", column));
        }
    }
    if version >= 21 {
        required_columns.push(("campaign_history", "entrants"));
    }
    if version >= 23 {
        required_columns.push(("timelapse_frames", "last_event_id"));
        for column in ["diplomacy_state_json", "last_event_id"] {
            required_columns.push(("timelapse_pending_captures", column));
        }
        for column in ["season_id", "frame_id", "state_json"] {
            required_columns.push(("timelapse_diplomacy_snapshots", column));
        }
        for column in [
            "id",
            "season_id",
            "tick_number",
            "kind",
            "faction_a",
            "faction_b",
            "payload_json",
            "created_at",
        ] {
            required_columns.push(("timelapse_events", column));
        }
    }
    if version >= 24 {
        required_columns.push(("war_members", "protectorate_id"));
        for column in ["id", "season_id", "suzerain_faction_id", "protectorate_faction_id", "created_at"] {
            required_columns.push(("protectorates", column));
        }
        for column in [
            "id",
            "season_id",
            "suzerain_faction_id",
            "protectorate_faction_id",
            "initiated_by",
            "proposed_by_user_id",
            "created_at",
        ] {
            required_columns.push(("protectorate_proposals", column));
        }
        for column in ["season_id", "faction_id", "remaining_ticks"] {
            required_columns.push(("protectorate_cooldowns", column));
        }
    }
    if version >= 25 {
        required_columns.extend([
            ("ceasefire_proposals", "terms_json"),
            ("ceasefire_schedules", "terms_json"),
        ]);
    }
    if version >= 30 {
        required_columns.extend([
            ("factions", "points"),
            ("factions", "ap_grant_cooldown_ticks"),
        ]);
        if version == 30 {
            required_columns.push(("factions", "points_per_tick"));
        }
    }
    let mut columns_by_table = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (table, column) in required_columns {
        columns_by_table.entry(table).or_default().push(column);
    }
    for (table, columns) in columns_by_table {
        let existing: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(&mut *conn)
            .await?;
        for column in columns {
            if !existing.iter().any(|name| name == column) {
                return Err(sqlx::Error::Protocol(format!(
                    "DBの必須カラムが不足しています (user_version={version}, missing={table}.{column})。破損または不完全なDBの可能性があります"
                )));
            }
        }
    }
    if version >= 1 {
        let has_clock_row: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM membership_clock WHERE id = 1)",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !has_clock_row {
            return Err(sqlx::Error::Protocol(format!(
                "DBの必須行が不足しています (user_version={version}, missing=membership_clock[id=1])。破損または不完全な復元DBの可能性があります"
            )));
        }
    }
    Ok(())
}

pub(super) async fn is_empty_db(conn: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
    // 別用途のDB・空の番号付きDB・必須構造欠損DB・対応上限超えDBは、WALへの切り替え前に止める。
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut *conn)
        .await?;
    if version < 0 {
        return Err(sqlx::Error::Protocol(format!(
            "DBバージョン {version} が不正です"
        )));
    }
    if version > SCHEMA_VERSION {
        return Err(sqlx::Error::Protocol(format!(
            "DBバージョン {version} は対応上限 {SCHEMA_VERSION} を超えています"
        )));
    }
    let empty: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)")
        .fetch_one(&mut *conn)
        .await?;
    if empty {
        if version != 0 {
            return Err(sqlx::Error::Protocol(format!(
                "空のDBにバージョン番号 ({version}) が設定されているため起動できません。破損または不完全なDBの可能性があります"
            )));
        }
        return Ok(true);
    }
    validate_existing_db_structure(conn, version).await?;
    Ok(false)
}

/// 初回シーズン確定前の起動メタデータ以外の実データを保持するテーブル一覧（旧スキーマ互換のため存在確認後に走査する）
const PERSISTENT_DATA_TABLES: &[&str] = &[
    "season_map_meta",
    "chunks",
    "cell_painter_chunks",
    "cell_development_chunks",
    "cell_encirclement",
    "point_transfer_proposals",
    "point_mutation_ops",
    "users",
    "sessions",
    "admin_sessions",
    "factions",
    "faction_members",
    "faction_join_requests",
    "faction_create_cooldowns",
    "faction_join_request_cooldowns",
    "faction_history",
    "player_logs",
    "timelapse_pending_captures",
    "timelapse_frames",
    "timelapse_faction_names",
    "timelapse_faction_colors",
    "timelapse_alliances",
    "timelapse_diplomacy_snapshots",
    "timelapse_events",
    "timelapse_archives",
    "diplomacy_wars",
    "ceasefire_proposals",
    "ceasefire_schedules",
    "ceasefire_cooldowns",
    "diplomacy_truces",
    "cession_proposals",
    "push_subscriptions",
    "user_notifications",
    "alliance_requests",
    "alliances",
    "alliance_members",
    "alliance_invites",
    "alliance_cooldowns",
    "protectorates",
    "protectorate_proposals",
    "protectorate_cooldowns",
    "campaigns",
    "campaign_groups",
    "campaign_history",
    "war_members",
    "war_wait",
    "war_offers",
    "account_access_stats",
];

/// 初回起動途中で書き込み得る起動メタデータキー（これらのみが残る DB は初回再試行を許可する）
const STARTUP_METADATA_ONLY_KEYS: &[&str] = &[
    "game_rules",
    "point_settlement_elapsed_ticks",
    "admin_auth_fingerprint",
    "server_boot_epoch",
    "vapid_public_key",
    "vapid_private_key",
];

/// 読み取り専用接続上で、既存 DB に起動メタデータ以外の実データが存在するか判定する（旧スキーマで未作成のテーブルは安全にスキップする）
async fn has_persistent_db_data_readonly(conn: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
    let existing_tables: std::collections::HashSet<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table'",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();

    for &table in PERSISTENT_DATA_TABLES {
        if !existing_tables.contains(table) {
            continue;
        }
        let sql = format!("SELECT EXISTS(SELECT 1 FROM \"{}\")", table);
        let exists: bool = sqlx::query_scalar(&sql).fetch_one(&mut *conn).await?;
        if exists {
            return Ok(true);
        }
    }

    if existing_tables.contains("membership_clock") {
        let has_ticks: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM membership_clock WHERE ticks > 0)",
        )
        .fetch_one(&mut *conn)
        .await?;
        if has_ticks {
            return Ok(true);
        }
    }

    if existing_tables.contains("game_settings") {
        let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM game_settings")
            .fetch_all(&mut *conn)
            .await?;
        if keys
            .iter()
            .any(|k| !STARTUP_METADATA_ONLY_KEYS.contains(&k.as_str()))
        {
            return Ok(true);
        }
    }

    Ok(false)
}

/// WAL 切替・スキーマ移行の前に読み取り専用接続で既存 DB の整合性を事前検査する。
/// `require_season_id` が true のとき、実データが存在するにもかかわらず `last_active_season_id` が欠落・破損している DB を
/// DB ヘッダ書き換え（WAL 切替）やマイグレーションより前で拒否する。
pub(super) async fn preflight_existing_db_readonly(
    conn: &mut SqliteConnection,
    require_season_id: bool,
) -> Result<bool, sqlx::Error> {
    let empty = is_empty_db(conn).await?;
    if empty || !require_season_id {
        return Ok(empty);
    }

    let season_id_raw: Option<String> = sqlx::query_scalar(
        "SELECT value FROM game_settings WHERE key = 'last_active_season_id'",
    )
    .fetch_optional(&mut *conn)
    .await?;
    match season_id_raw {
        Some(raw) => {
            if raw.trim().parse::<i64>().is_ok_and(|n| n > 0) {
                Ok(false)
            } else {
                Err(sqlx::Error::Protocol(format!(
                    "既存DBの last_active_season_id ({raw:?}) が不正なため、WAL切替・マイグレーションを行わず起動を中止しました。バックアップからDBを復元してください"
                )))
            }
        }
        None => {
            if has_persistent_db_data_readonly(conn).await? {
                return Err(sqlx::Error::Protocol(
                    "既存データが存在するDBで last_active_season_id が欠落しているため、WAL切替・マイグレーションおよび初回起動としての初期化を行わず起動を中止しました。バックアップからDBを復元してください"
                        .into(),
                ));
            }
            Ok(false)
        }
    }
}

const ALLIANCE_COOLDOWNS: &str = "CREATE TABLE alliance_cooldowns (season_id INTEGER NOT NULL, faction_id INTEGER NOT NULL,
            remaining_ticks INTEGER NOT NULL, PRIMARY KEY(season_id, faction_id))";
const WAR_ROSTER: &str = "CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
          CASE WHEN p.seat IS NULL THEN p.fid ELSE
           (SELECT faction_id FROM alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
          END representative
          FROM war_members p JOIN campaigns c ON c.id=p.war_id
          LEFT JOIN alliance_members m ON p.seat=m.id
          LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid";

// 削除後は war_joint から対象ペアが消えるため、離脱する席と交戦ペアを先に照合する。
const INVALIDATE_LEAVING_PAIR: &str = "CREATE TRIGGER invalidate_leaving_pair BEFORE DELETE ON alliance_members BEGIN
          DELETE FROM war_offers WHERE war_id IN (
            SELECT p.war_id FROM war_members p JOIN war_joint j ON j.war_id=p.war_id
             WHERE p.seat=OLD.id AND p.fid IN (j.faction_a,j.faction_b)
          );
         END";

const INVALIDATE_WAR_OFFERS_TRIGGER: &str = "CREATE TRIGGER invalidate_war_offers AFTER DELETE ON alliance_members BEGIN
          DELETE FROM war_offers
           WHERE ((sender=OLD.faction_id OR recipient=OLD.faction_id)
                  AND NOT EXISTS (
                      SELECT 1 FROM war_joint
                       WHERE war_id=war_offers.war_id
                         AND ((rep_a=war_offers.sender AND rep_b=war_offers.recipient)
                           OR (rep_a=war_offers.recipient AND rep_b=war_offers.sender))
                  ));
          DELETE FROM war_wait WHERE war_id IN (
            SELECT p.war_id FROM war_members p
             WHERE p.seat=OLD.id
               AND NOT (
                 p.protectorate_id IS NOT NULL
                 AND EXISTS (SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)
               )
          ) AND defender=OLD.faction_id;
         END";

// 従来の未採番DBは user_version = 0。
// v30: 領土開発・勢力ポイント・冪等操作テーブルの追加、および停戦条件 point_transfer タグ非対応の旧バイナリによる無条件停戦化防止のため版を更新。
// v31: factions の負残高許可・points_per_tick 削除、進行中シーズンの開発度1・全勢力残高0への一回リセット、新経済設定への移行。
pub(super) const SCHEMA_VERSION: i64 = 31;

// v6 以前の延長済みセッションだけ期限を短縮し、以降の定期削除は保存期限の索引で絞る。
async fn normalize_user_session_expiries(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let mut first = i64::MIN;
    loop {
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT rowid, created_at, expires_at_unix FROM sessions
             WHERE rowid >= ? ORDER BY rowid LIMIT 500",
        )
        .bind(first)
        .fetch_all(&mut *conn)
        .await?;
        let Some(&(last, _, _)) = rows.last() else { break };
        for (id, created, stored) in rows {
            // 発行時刻が不正な行は認証と同様に失効扱いにする。
            let expiry = crate::auth::effective_user_session_expiry(&created, stored).unwrap_or(i64::MIN);
            if expiry < stored {
                sqlx::query("UPDATE sessions SET expires_at_unix = ? WHERE rowid = ?")
                    .bind(expiry)
                    .bind(id)
                    .execute(&mut *conn)
                    .await?;
            }
        }
        let Some(next) = last.checked_add(1) else { break };
        first = next;
    }
    Ok(())
}

async fn migrate_schema(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&mut *conn).await?;
    if version > SCHEMA_VERSION {
        return Err(sqlx::Error::Protocol(format!(
            "DBバージョン {version} は対応上限 {SCHEMA_VERSION} を超えています"
        )));
    }
    migrate_schema_v1_to_v17(conn, version).await?;
    migrate_schema_v18_to_v30(conn, version).await?;
    if version < 31 {
        migrate_schema_v31(conn).await?;
    }
    if version < SCHEMA_VERSION {
        sqlx::query(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
            .execute(conn)
            .await?;
    }
    Ok(())
}

async fn migrate_schema_v1_to_v17(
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
                    sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"))
                        .execute(&mut *conn).await?;
                }
                // 旧提案の作成Tickは復元できないため移行時から通常の受付期間を確保する。
                sqlx::query(&format!("UPDATE {table} SET expires_tick=(SELECT ticks+20 FROM membership_clock),
                    effective_tick=(SELECT ticks+30 FROM membership_clock)"))
                    .execute(&mut *conn).await?;
            }
            sqlx::query(&format!("CREATE INDEX IF NOT EXISTS idx_{table}_expiry ON {table}(expires_tick)"))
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
            let exists: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = '{col}')"
            ))
            .fetch_one(&mut *conn)
            .await?;
            if !exists {
                sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {col} {def}"))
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

async fn migrate_schema_v18_to_v30(
    conn: &mut SqliteConnection,
    version: i64,
) -> Result<(), sqlx::Error> {
    if version < 18 {
        let has_col: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('faction_members') WHERE name = 'joined_gen')",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !has_col {
            sqlx::query(
                "ALTER TABLE faction_members ADD COLUMN joined_gen INTEGER NOT NULL DEFAULT 0",
            )
            .execute(&mut *conn)
            .await?;
        }
        for sql in [
            "CREATE TABLE IF NOT EXISTS faction_member_gen_seq (
                id INTEGER PRIMARY KEY CHECK(id = 1),
                next_gen INTEGER NOT NULL
            )",
            "INSERT OR IGNORE INTO faction_member_gen_seq (id, next_gen) VALUES (1, 1)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        let max_existing: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(joined_gen), 0) FROM faction_members")
                .fetch_one(&mut *conn)
                .await?;
        let mut next_gen: i64 =
            sqlx::query_scalar("SELECT next_gen FROM faction_member_gen_seq WHERE id = 1")
                .fetch_one(&mut *conn)
                .await?;
        if next_gen <= max_existing {
            next_gen = max_existing.saturating_add(1);
        }
        // 1人ずつの UPDATE を避け、単一の集合更新で未採番行を joined_at, faction_id, user_id 順に採番する
        let updated = sqlx::query(
            "WITH ranked AS (
                SELECT faction_id,
                       user_id,
                       ROW_NUMBER() OVER (ORDER BY joined_at ASC, faction_id ASC, user_id ASC) AS rn
                FROM faction_members
                WHERE joined_gen <= 0
            )
            UPDATE faction_members
            SET joined_gen = ?1 + ranked.rn - 1
            FROM ranked
            WHERE faction_members.faction_id = ranked.faction_id
              AND faction_members.user_id = ranked.user_id",
        )
        .bind(next_gen)
        .execute(&mut *conn)
        .await?;
        let assigned_count = i64::try_from(updated.rows_affected()).unwrap_or(i64::MAX);
        next_gen = next_gen.saturating_add(assigned_count);
        sqlx::query("UPDATE faction_member_gen_seq SET next_gen = ? WHERE id = 1")
            .bind(next_gen)
            .execute(&mut *conn)
            .await?;
        // 削除後の再加入やシーズンリセット後でも同じ加入世代が再利用されないよう単調増加カウンターで採番する
        sqlx::query(
            "CREATE TRIGGER IF NOT EXISTS assign_faction_member_gen AFTER INSERT ON faction_members
             BEGIN
                UPDATE faction_members
                SET joined_gen = (SELECT next_gen FROM faction_member_gen_seq WHERE id = 1)
                WHERE faction_id = NEW.faction_id AND user_id = NEW.user_id;
                UPDATE faction_member_gen_seq
                SET next_gen = next_gen + 1
                WHERE id = 1;
             END",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 19 {
        // 終戦で campaigns が消えた後も、シーズン内の再戦・世界大戦の採番に使う。
        for sql in [
            "CREATE TABLE IF NOT EXISTS campaign_history (
                id INTEGER PRIMARY KEY, season_id INTEGER NOT NULL, war_id INTEGER NOT NULL,
                at TEXT, entrant INTEGER, entrants TEXT, attack_key INTEGER NOT NULL, defense_key INTEGER NOT NULL,
                round INTEGER NOT NULL, peak INTEGER NOT NULL, world INTEGER NOT NULL
            )",
            "CREATE INDEX IF NOT EXISTS idx_history_war ON campaign_history(war_id,id)",
            "CREATE INDEX IF NOT EXISTS idx_history_pair ON campaign_history(
                season_id,min(attack_key,defense_key),max(attack_key,defense_key),round)",
            "CREATE INDEX IF NOT EXISTS idx_history_world ON campaign_history(season_id,world)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        let wars = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM campaigns c WHERE NOT EXISTS
             (SELECT 1 FROM campaign_history h WHERE h.war_id=c.id) ORDER BY id",
        ).fetch_all(&mut *conn).await?;
        for war in wars {
            super::wars::record_expansion(conn, war, None, &[]).await?;
        }
    }
    if version < 20 {
        for sql in [
            "CREATE TABLE IF NOT EXISTS campaign_groups(
                war_id INTEGER PRIMARY KEY, season_id INTEGER NOT NULL, parent INTEGER NOT NULL,
                attack_name TEXT, defense_name TEXT, archived TEXT)",
            "CREATE INDEX IF NOT EXISTS idx_campaign_parent ON campaign_groups(parent,war_id)",
            "CREATE VIEW IF NOT EXISTS campaign_events AS SELECT war_id, id, json_object(
               'at',at,'entrant',entrant,'attack_alliance',attack_key<0,'defense_alliance',defense_key<0,
               'round',round,'peak',peak,'world',world) AS event FROM campaign_history",
            // 最終ペアの戦績加算後、clear_campaign が名簿を削除する前に保存する。
            "CREATE TRIGGER IF NOT EXISTS archive_group_member BEFORE DELETE ON campaigns
             WHEN EXISTS(SELECT 1 FROM campaign_groups WHERE war_id=OLD.id) BEGIN
               UPDATE campaign_groups SET archived=json_object(
                 'id',OLD.id,'attacker',OLD.origin,'defender',OLD.target,'started_at',OLD.started_at,
                 'attack_name',OLD.attack_name,'defense_name',OLD.defense_name,
                 'history',(SELECT json_group_array(json(event)) FROM
                            (SELECT event FROM campaign_events WHERE war_id=OLD.id ORDER BY id)),
                 'members',(SELECT json_group_array(json_object(
                    'id',fid,'name',name,'attacking',attacking,'joined',joined,'alive',alive,
                    'leader',fid,'alliance_id',NULL,'captured',captured,'lost',lost))
                    FROM war_roster WHERE war_id=OLD.id AND joined),
                 'waiting',json_array(),'offers',json_array())
               WHERE war_id=OLD.id;
               DELETE FROM campaign_groups WHERE parent=(SELECT parent FROM campaign_groups WHERE war_id=OLD.id)
                 AND NOT EXISTS(SELECT 1 FROM campaign_groups g WHERE g.parent=campaign_groups.parent AND g.archived IS NULL);
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        let seasons = sqlx::query_scalar::<_, i64>("SELECT DISTINCT season_id FROM campaigns")
            .fetch_all(&mut *conn).await?;
        for season in seasons {
            super::wars::merge_related(conn, season, None, None).await?;
        }
    }
    if version < 21 {
        let has_entrants: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('campaign_history') WHERE name = 'entrants')",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !has_entrants {
            sqlx::query("ALTER TABLE campaign_history ADD COLUMN entrants TEXT")
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query("DROP VIEW IF EXISTS campaign_events")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "CREATE VIEW IF NOT EXISTS campaign_events AS SELECT war_id, id, json_object(
               'at',at,'entrant',entrant,
               'entrants',CASE WHEN entrants IS NOT NULL THEN json(entrants)
                               WHEN entrant IS NOT NULL THEN json_array(entrant)
                               ELSE json_array() END,
               'attack_alliance',attack_key<0,'defense_alliance',defense_key<0,
               'round',round,'peak',peak,'world',world) AS event FROM campaign_history",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 22 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('timelapse_pending_captures') WHERE name = 'alliances_json')",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !exists {
            sqlx::query(
                "ALTER TABLE timelapse_pending_captures ADD COLUMN alliances_json TEXT NOT NULL DEFAULT '[]'",
            )
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS timelapse_alliances (
                season_id INTEGER NOT NULL,
                frame_id INTEGER NOT NULL,
                alliances_json TEXT NOT NULL,
                PRIMARY KEY (season_id, frame_id)
            )
            "#,
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 23 {
        for sql in [
            r#"
            CREATE TABLE IF NOT EXISTS timelapse_diplomacy_snapshots (
                season_id INTEGER NOT NULL,
                frame_id INTEGER NOT NULL,
                state_json TEXT NOT NULL,
                PRIMARY KEY (season_id, frame_id)
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS timelapse_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                tick_number INTEGER NOT NULL,
                kind TEXT NOT NULL,
                faction_a INTEGER,
                faction_b INTEGER,
                payload_json TEXT NOT NULL DEFAULT '{}',
                created_at TEXT NOT NULL
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_timelapse_events_season_id ON timelapse_events (season_id, id)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        for (table, col, col_def) in [
            ("timelapse_frames", "last_event_id", "INTEGER"),
            ("timelapse_pending_captures", "diplomacy_state_json", "TEXT NOT NULL DEFAULT ''"),
            ("timelapse_pending_captures", "last_event_id", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            let has_col: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?)"
            ))
            .bind(col)
            .fetch_one(&mut *conn)
            .await?;
            if !has_col {
                sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {col} {col_def}"))
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    if version < 24 {
        for sql in [
            r#"
            CREATE TABLE IF NOT EXISTS protectorates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                suzerain_faction_id INTEGER NOT NULL,
                protectorate_faction_id INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(season_id, protectorate_faction_id),
                CHECK(suzerain_faction_id <> protectorate_faction_id)
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_protectorates_suzerain ON protectorates(season_id, suzerain_faction_id)",
            r#"
            CREATE TABLE IF NOT EXISTS protectorate_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                suzerain_faction_id INTEGER NOT NULL,
                protectorate_faction_id INTEGER NOT NULL,
                initiated_by TEXT NOT NULL CHECK(initiated_by IN ('suzerain', 'protectorate')),
                proposed_by_user_id INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE(season_id, suzerain_faction_id, protectorate_faction_id)
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_protectorate_proposals_season ON protectorate_proposals(season_id, suzerain_faction_id, protectorate_faction_id)",
            r#"
            CREATE TABLE IF NOT EXISTS protectorate_cooldowns (
                season_id INTEGER NOT NULL,
                faction_id INTEGER NOT NULL,
                remaining_ticks INTEGER NOT NULL,
                PRIMARY KEY(season_id, faction_id)
            )
            "#,
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        let has_prot_col: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('war_members') WHERE name = 'protectorate_id')",
        )
        .fetch_one(&mut *conn)
        .await?;
        if !has_prot_col {
            sqlx::query("ALTER TABLE war_members ADD COLUMN protectorate_id INTEGER")
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_war_protectorate ON war_members(protectorate_id)")
            .execute(&mut *conn)
            .await?;
        sqlx::query("DROP VIEW IF EXISTS war_roster")
            .execute(&mut *conn)
            .await?;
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
        .execute(&mut *conn)
        .await?;
        for sql in [
            "CREATE TRIGGER IF NOT EXISTS remove_protectorate_faction AFTER DELETE ON factions BEGIN
               DELETE FROM protectorate_proposals WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorates WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorate_cooldowns WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS invalidate_protectorate_wait AFTER DELETE ON protectorates BEGIN
               DELETE FROM war_wait WHERE war_id IN (SELECT war_id FROM war_members WHERE protectorate_id=OLD.id)
                 AND defender=OLD.suzerain_faction_id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    }
    if version < 25 {
        for table in ["ceasefire_proposals", "ceasefire_schedules"] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name = 'terms_json')",
            )
            .bind(table)
            .fetch_one(&mut *conn)
            .await?;
            if !exists {
                sqlx::query(&format!(
                    "ALTER TABLE {table} ADD COLUMN terms_json TEXT NOT NULL DEFAULT '[]'"
                ))
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    if version < 26 {
        // 現役の保護関係由来の防衛待機は同盟脱退で消去しない
        sqlx::query("DROP TRIGGER IF EXISTS invalidate_war_offers")
            .execute(&mut *conn)
            .await?;
        sqlx::query(INVALIDATE_WAR_OFFERS_TRIGGER)
            .execute(&mut *conn)
            .await?;
    }
    if version < 27 {
        // 同盟脱退後も現役の保護関係に基づく宗主国防衛を代表ありとして扱う
        sqlx::query("DROP VIEW IF EXISTS war_roster")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
              CASE
                WHEN p.seat IS NULL THEN p.fid
                WHEN m.alliance_id IS NOT NULL THEN
                  (SELECT faction_id FROM alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
                WHEN p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id) THEN p.fid
                ELSE NULL
              END representative,
              (p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)) protectorate_active
              FROM war_members p JOIN campaigns c ON c.id=p.war_id
              LEFT JOIN alliance_members m ON p.seat=m.id
              LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 28 {
        // 失効した旧加盟席ではなく現役の同盟所属のみで一括停戦対象 (war_joint) を判定する
        sqlx::query("DROP VIEW IF EXISTS war_joint")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "CREATE VIEW war_joint AS SELECT w.war_id,w.faction_a,w.faction_b,
               a.representative rep_a,b.representative rep_b
               FROM diplomacy_wars w JOIN war_roster a ON a.war_id=w.war_id AND a.fid=w.faction_a
               JOIN war_roster b ON b.war_id=w.war_id AND b.fid=w.faction_b
               WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
                 AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 29 {
        // 加盟席が失効した側（seat IS NOT NULL AND alliance_id IS NULL）を含むペアを一括停戦対象から外す
        sqlx::query("DROP VIEW IF EXISTS war_joint")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "CREATE VIEW war_joint AS SELECT w.war_id,w.faction_a,w.faction_b,
               a.representative rep_a,b.representative rep_b
               FROM diplomacy_wars w JOIN war_roster a ON a.war_id=w.war_id AND a.fid=w.faction_a
               JOIN war_roster b ON b.war_id=w.war_id AND b.fid=w.faction_b
               WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
                 AND (a.seat IS NULL OR a.alliance_id IS NOT NULL)
                 AND (b.seat IS NULL OR b.alliance_id IS NOT NULL)
                 AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)",
        )
        .execute(&mut *conn)
        .await?;
    }
    if version < 30 {
        for sql in [
            r#"
            CREATE TABLE IF NOT EXISTS cell_development_chunks (
                season_id INTEGER NOT NULL,
                chunk_id INTEGER NOT NULL,
                data BLOB NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (season_id, chunk_id)
            )
            "#,
            r#"
            CREATE TABLE IF NOT EXISTS point_transfer_proposals (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                season_id INTEGER NOT NULL,
                from_faction_id INTEGER NOT NULL,
                to_faction_id INTEGER NOT NULL,
                amount INTEGER NOT NULL CHECK (amount > 0),
                proposed_by INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                UNIQUE (season_id, from_faction_id, to_faction_id)
            )
            "#,
            "CREATE INDEX IF NOT EXISTS idx_point_transfer_proposals_season ON point_transfer_proposals (season_id, id DESC)",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        for (col, def) in [
            ("points", "INTEGER NOT NULL DEFAULT 0 CHECK (points >= 0)"),
            ("points_per_tick", "INTEGER NOT NULL DEFAULT 0 CHECK (points_per_tick >= 0)"),
            ("ap_grant_cooldown_ticks", "INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0)"),
        ] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('factions') WHERE name = ?)",
            )
            .bind(col)
            .fetch_one(&mut *conn)
            .await?;
            if !exists {
                sqlx::query(&format!("ALTER TABLE factions ADD COLUMN {col} {def}"))
                    .execute(&mut *conn)
                    .await?;
            }
        }
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS point_mutation_ops (
                season_id INTEGER NOT NULL,
                faction_id INTEGER NOT NULL,
                actor_user_id INTEGER NOT NULL,
                op_kind TEXT NOT NULL,
                op_id TEXT NOT NULL,
                request_hash TEXT NOT NULL,
                response_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (season_id, faction_id, op_kind, op_id)
            )
            "#,
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn migrate_schema_v31(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
        let now = super::now_rfc3339();
        // 0. 残高・開発度・factionsテーブルを変更する前に、対象シーズンの盤面整合性を検証する
        let active_season_raw: Option<String> =
            sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'last_active_season_id'")
                .fetch_optional(&mut *conn)
                .await?;
        let target_season: Option<i64> = match active_season_raw {
            Some(raw) => {
                let parsed = raw.trim().parse::<i64>().map_err(|e| {
                    sqlx::Error::Protocol(format!(
                        "last_active_season_id の値が不正です ({raw}): {e}"
                    ))
                })?;
                Some(parsed)
            }
            None => None,
        };

        let seasons_to_validate: Vec<i64> = if let Some(sid) = target_season {
            vec![sid]
        } else {
            let mut sids: Vec<i64> = sqlx::query_scalar(
                "SELECT season_id FROM season_map_meta UNION SELECT season_id FROM chunks ORDER BY 1",
            )
            .fetch_all(&mut *conn)
            .await?;
            sids.dedup();
            sids
        };

        let mut planned_dev_chunks: Vec<(i64, i64, Vec<u8>)> = Vec::new();
        for sid in seasons_to_validate {
            let meta = super::board::load_map_meta_in_conn(&mut *conn, sid)
                .await
                .map_err(|e| sqlx::Error::Protocol(format!("v31移行: {e}")))?;
            let chunk_rows: Vec<(i64, Vec<u8>)> =
                sqlx::query_as("SELECT chunk_id, data FROM chunks WHERE season_id = ?")
                    .bind(sid)
                    .fetch_all(&mut *conn)
                    .await?;

            let Some(params) = meta else {
                if !chunk_rows.is_empty() {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: season_map_meta が欠落しています (season_id={sid}, chunks={})",
                        chunk_rows.len()
                    )));
                }
                if target_season == Some(sid) {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: 継続シーズン (season_id={sid}) の盤面データ（season_map_meta / chunks）が欠落しています"
                    )));
                }
                continue;
            };
            let expected_chunks_i64 = ((params.width / crate::board::CHUNK_SIZE)
                .checked_mul(params.height / crate::board::CHUNK_SIZE)
                .ok_or_else(|| {
                    sqlx::Error::Protocol(format!(
                        "v31移行: 期待チャンク数がオーバーフローしました (season_id={sid}, width={}, height={})",
                        params.width, params.height
                    ))
                })?) as i64;
            if (chunk_rows.len() as i64) != expected_chunks_i64 {
                return Err(sqlx::Error::Protocol(format!(
                    "v31移行: チャンク数が一致しません (season_id={sid}, expected={expected_chunks_i64}, got={})",
                    chunk_rows.len()
                )));
            }
            let mut seen_ids = std::collections::HashSet::with_capacity(chunk_rows.len());
            for (cid, data) in chunk_rows {
                if cid < 0 || cid >= expected_chunks_i64 {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: 不正なチャンクIDが存在します (season_id={sid}, chunk_id={cid})"
                    )));
                }
                if !seen_ids.insert(cid) {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: チャンクIDが重複しています (season_id={sid}, chunk_id={cid})"
                    )));
                }
                if data.len() != crate::board::CHUNK_BYTE_LEN {
                    return Err(sqlx::Error::Protocol(format!(
                        "v31移行: チャンクサイズが不正です (season_id={sid}, chunk_id={cid}, expected={}, got={})",
                        crate::board::CHUNK_BYTE_LEN,
                        data.len()
                    )));
                }
                let mut dev_blob = vec![0u8; crate::board::CHUNK_CELL_COUNT];
                let mut has_nonzero = false;
                for (i, slot) in dev_blob.iter_mut().enumerate() {
                    let raw_cell: [u8; 8] = data[i * 8..i * 8 + 8].try_into().unwrap();
                    let cell = crate::board::Cell::from_le_bytes(raw_cell);
                    if cell.is_land() && cell.layers > crate::board::MAX_LAYERS_LIMIT {
                        return Err(sqlx::Error::Protocol(format!(
                            "v31移行: チャンク {cid} のセル層数が絶対上限 {} を超えています: {} (season_id={sid})",
                            crate::board::MAX_LAYERS_LIMIT,
                            cell.layers
                        )));
                    }
                    if cell.is_land() && cell.faction_id != 0 {
                        *slot = crate::board::MIN_OWNED_DEVELOPMENT;
                        has_nonzero = true;
                    }
                }
                if has_nonzero {
                    planned_dev_chunks.push((sid, cid, dev_blob));
                }
            }
        }

        // 1. factions を負残高許可・points_per_tick 廃止構成で再構築し、残高を0へ一回リセットする
        let has_sqlite_seq: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sqlite_sequence')",
        )
        .fetch_one(&mut *conn)
        .await?;
        let saved_seq: Option<i64> = if has_sqlite_seq {
            sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'factions'")
                .fetch_optional(&mut *conn)
                .await?
        } else {
            None
        };

        // factions を参照するビューとトリガを退避・一時削除し、再構築後に元の定義をそのまま復元する
        // （PRAGMA legacy_alter_table に頼らず同一トランザクション内で原子的にロールバック可能にする）
        let dep_objects: [(&str, &str); 6] = [
            ("view", "war_roster"),
            ("view", "war_joint"),
            ("trigger", "archive_group_member"),
            ("trigger", "invalidate_joint_offer"),
            ("trigger", "invalidate_leaving_pair"),
            ("trigger", "invalidate_war_offers"),
        ];
        let mut saved_dep_sqls: Vec<String> = Vec::with_capacity(dep_objects.len());
        for (obj_type, obj_name) in dep_objects {
            if let Some(sql) = sqlx::query_scalar::<_, Option<String>>(
                "SELECT sql FROM sqlite_master WHERE type = ? AND name = ?",
            )
            .bind(obj_type)
            .bind(obj_name)
            .fetch_optional(&mut *conn)
            .await?
            .flatten()
            {
                saved_dep_sqls.push(sql);
            }
        }
        for (obj_type, obj_name) in dep_objects.into_iter().rev() {
            let kw = if obj_type == "view" { "VIEW" } else { "TRIGGER" };
            sqlx::query(&format!("DROP {kw} IF EXISTS {obj_name}"))
                .execute(&mut *conn)
                .await?;
        }

        for sql in [
            r#"
            CREATE TABLE factions_v31 (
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
                points INTEGER NOT NULL DEFAULT 0,
                ap_grant_cooldown_ticks INTEGER NOT NULL DEFAULT 0 CHECK (ap_grant_cooldown_ticks >= 0),
                created_at TEXT NOT NULL,
                UNIQUE (season_id, name),
                UNIQUE (season_id, color_id)
            )
            "#,
            r#"
            INSERT INTO factions_v31 (
                id, season_id, name, color_id, leader_user_id,
                initial_core_used, territory_count, core_count,
                is_extinct, ever_had_territory,
                allow_auto_paint, allow_member_declare_war, allow_member_recolor,
                join_policy, protection_remaining_ticks,
                points, ap_grant_cooldown_ticks, created_at
            )
            SELECT
                id, season_id, name, color_id, leader_user_id,
                initial_core_used, territory_count, core_count,
                is_extinct, ever_had_territory,
                allow_auto_paint, allow_member_declare_war, allow_member_recolor,
                join_policy, protection_remaining_ticks,
                0, ap_grant_cooldown_ticks, created_at
            FROM factions
            "#,
            "DROP TABLE factions",
            "ALTER TABLE factions_v31 RENAME TO factions",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }

        let max_id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM factions")
            .fetch_one(&mut *conn)
            .await?;
        let target_seq = saved_seq.unwrap_or(0).max(max_id);
        if target_seq > 0 {
            let updated = sqlx::query("UPDATE sqlite_sequence SET seq = ? WHERE name = 'factions'")
                .bind(target_seq)
                .execute(&mut *conn)
                .await?
                .rows_affected();
            if updated == 0 {
                sqlx::query("INSERT INTO sqlite_sequence (name, seq) VALUES ('factions', ?)")
                    .bind(target_seq)
                    .execute(&mut *conn)
                    .await?;
            }
        }

        for sql in [
            "CREATE INDEX idx_factions_season_order ON factions (season_id, territory_count DESC, core_count DESC, id ASC)",
            "CREATE TRIGGER remove_alliance_faction AFTER DELETE ON factions BEGIN
               DELETE FROM alliance_invites WHERE season_id=OLD.season_id AND faction_id=OLD.id;
               DELETE FROM alliance_members WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS remove_applicant AFTER DELETE ON factions BEGIN
                DELETE FROM alliance_requests WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
            "CREATE TRIGGER IF NOT EXISTS remove_protectorate_faction AFTER DELETE ON factions BEGIN
               DELETE FROM protectorate_proposals WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorates WHERE season_id=OLD.season_id AND (suzerain_faction_id=OLD.id OR protectorate_faction_id=OLD.id);
               DELETE FROM protectorate_cooldowns WHERE season_id=OLD.season_id AND faction_id=OLD.id;
             END",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        for sql in saved_dep_sqls {
            sqlx::query(&sql).execute(&mut *conn).await?;
        }

        // 2. 進行中シーズンの全領有マスの開発度を1へ一回リセットする（空き地・海は0、疎保存）
        if let Some(sid) = target_season {
            sqlx::query("DELETE FROM cell_development_chunks WHERE season_id = ?")
                .bind(sid)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("DELETE FROM cell_development_chunks")
                .execute(&mut *conn)
                .await?;
        }
        for (sid, cid, dev_blob) in planned_dev_chunks {
            sqlx::query(
                "INSERT OR REPLACE INTO cell_development_chunks (season_id, chunk_id, data, updated_at)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(sid)
            .bind(cid)
            .bind(dev_blob)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        // 3. 変更対象・新設の管理設定のみ新既定値へ変換し、意味が変わらない設定は維持する
        if let Some(raw_rules) =
            sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'game_rules'")
                .fetch_optional(&mut *conn)
                .await?
        {
            let mut val: serde_json::Value = serde_json::from_str(&raw_rules).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: game_rules のJSON解析に失敗しました: {e}"))
            })?;
            let obj = val.as_object_mut().ok_or_else(|| {
                sqlx::Error::Protocol("v31移行: game_rules がJSONオブジェクトではありません".into())
            })?;
            obj.insert("max_development".into(), serde_json::json!(crate::board::DEFAULT_MAX_DEVELOPMENT));
            obj.insert("dev1_core_point_income".into(), serde_json::json!(crate::board::DEFAULT_DEV1_CORE_POINT_INCOME));
            obj.insert("occupied_base_upkeep".into(), serde_json::json!(crate::board::DEFAULT_OCCUPIED_BASE_UPKEEP));
            obj.insert("point_settlement_interval_ticks".into(), serde_json::json!(crate::board::DEFAULT_POINT_SETTLEMENT_INTERVAL_TICKS));
            // v31移行当時の旧仕様固定値（新方式の既定値変更に影響させない）
            obj.insert("point_ap_refill_all_cost".into(), serde_json::json!(100_000i64));
            obj.insert("supply_cut_abandon_ticks".into(), serde_json::json!(crate::board::DEFAULT_SUPPLY_CUT_ABANDON_TICKS));
            obj.insert("protectorate_point_tribute_pct".into(), serde_json::json!(crate::board::DEFAULT_PROTECTORATE_POINT_TRIBUTE_PCT));
            obj.remove("point_ap_grant_cost_per_member_ap");
            obj.remove("point_ap_grant_max_ap");
            obj.remove("protectorate_ap_tribute_pct");
            let updated_json = serde_json::to_string(&val).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: game_rules のシリアライズに失敗しました: {e}"))
            })?;
            sqlx::query(
                "INSERT INTO game_settings (key, value, updated_at) VALUES ('game_rules', ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(updated_json)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        if let Some(raw_cost) =
            sqlx::query_scalar::<_, String>("SELECT value FROM game_settings WHERE key = 'cost_config'")
                .fetch_optional(&mut *conn)
                .await?
        {
            let mut val: serde_json::Value = serde_json::from_str(&raw_cost).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: cost_config のJSON解析に失敗しました: {e}"))
            })?;
            let obj = val.as_object_mut().ok_or_else(|| {
                sqlx::Error::Protocol("v31移行: cost_config がJSONオブジェクトではありません".into())
            })?;
            obj.insert("dev_ap_base_cost".into(), serde_json::json!(crate::board::DEFAULT_DEV_AP_BASE_COST));
            obj.remove("dev_ap_cost_step");
            obj.remove("dev_ap_cost_increment");
            let updated_json = serde_json::to_string(&val).map_err(|e| {
                sqlx::Error::Protocol(format!("v31移行: cost_config のシリアライズに失敗しました: {e}"))
            })?;
            sqlx::query(
                "INSERT INTO game_settings (key, value, updated_at) VALUES ('cost_config', ?, ?)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            )
            .bind(updated_json)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }

        sqlx::query(
            "INSERT INTO game_settings (key, value, updated_at) VALUES ('point_settlement_elapsed_ticks', '0', ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(&now)
        .execute(&mut *conn)
        .await?;
    Ok(())
}


pub(super) async fn create_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = begin_immediate(pool).await?;
    if !is_empty_db(&mut tx).await? {
        migrate_schema(&mut tx).await?;
        return tx.commit().await;
    }

    let statements = [
        r#"
        CREATE TABLE season_map_meta (
            season_id INTEGER PRIMARY KEY,
            board_width INTEGER NOT NULL,
            board_height INTEGER NOT NULL,
            land_ratio_pct INTEGER NOT NULL,
            continent_ratio_pct INTEGER NOT NULL DEFAULT 80,
            max_island_count INTEGER,
            max_lake_count INTEGER,
            seed INTEGER NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE chunks (
            season_id INTEGER NOT NULL,
            chunk_id INTEGER NOT NULL,
            data BLOB NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (season_id, chunk_id)
        );
        "#,
        r#"
        CREATE TABLE cell_painter_chunks (
            season_id INTEGER NOT NULL,
            chunk_id INTEGER NOT NULL,
            data BLOB NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (season_id, chunk_id)
        );
        "#,
        r#"
        CREATE TABLE cell_encirclement (
            season_id INTEGER NOT NULL,
            cell_idx INTEGER NOT NULL,
            owner_faction_id INTEGER NOT NULL,
            ticks INTEGER NOT NULL CHECK (ticks > 0),
            PRIMARY KEY (season_id, cell_idx)
        );
        "#,
        r#"
        CREATE TABLE users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            ap INTEGER NOT NULL DEFAULT 30 CHECK (ap >= 0),
            faction_id INTEGER NOT NULL DEFAULT 0,
            auto_paint_enabled INTEGER NOT NULL DEFAULT 0,
            auto_paint_pct INTEGER NOT NULL DEFAULT 50,
            auto_paint_ap_mode TEXT NOT NULL DEFAULT 'ratio',
            auto_paint_reserve_ap INTEGER NOT NULL DEFAULT 50,
            auto_paint_mode TEXT NOT NULL DEFAULT 'all',
            auto_paint_target_layers INTEGER NOT NULL DEFAULT 0,
            auto_paint_targets TEXT NOT NULL DEFAULT '{}',
            auto_paint_strategy TEXT NOT NULL DEFAULT 'default',
            auto_paint_strategy_faction_id INTEGER NOT NULL DEFAULT 0,
            last_disconnected_at INTEGER,
            registered_ip TEXT,
            last_ip TEXT,
            last_user_agent TEXT,
            created_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE sessions (
            token TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            expires_at_unix INTEGER NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        "#,
        r#"
        CREATE TABLE admin_sessions (
            token TEXT PRIMARY KEY,
            admin_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            expires_at_unix INTEGER NOT NULL
        );
        "#,
        r#"
        CREATE TABLE game_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE player_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            actor_user_id INTEGER NOT NULL DEFAULT 0,
            username TEXT NOT NULL,
            faction_id INTEGER NOT NULL DEFAULT 0,
            target_faction_id INTEGER NOT NULL DEFAULT 0,
            category TEXT NOT NULL,
            summary TEXT NOT NULL,
            visibility INTEGER NOT NULL DEFAULT 0,
            highlight_cells TEXT,
            created_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE timelapse_frames (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            tick_number INTEGER NOT NULL,
            board_width INTEGER NOT NULL,
            board_height INTEGER NOT NULL,
            snapshot_gz BLOB NOT NULL,
            encoding INTEGER NOT NULL DEFAULT 0,
            keyframe_id INTEGER,
            max_layers INTEGER,
            assimilation_required_ticks INTEGER,
            content_hash TEXT,
            last_event_id INTEGER,
            created_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE timelapse_faction_names (
            season_id INTEGER NOT NULL,
            frame_id INTEGER NOT NULL,
            faction_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            PRIMARY KEY (season_id, faction_id, frame_id)
        );
        "#,
        r#"
        CREATE TABLE timelapse_faction_colors (
            season_id INTEGER NOT NULL,
            frame_id INTEGER NOT NULL,
            faction_id INTEGER NOT NULL,
            color_id INTEGER NOT NULL,
            PRIMARY KEY (season_id, faction_id, frame_id)
        );
        "#,
        r#"
        CREATE TABLE timelapse_alliances (
            season_id INTEGER NOT NULL,
            frame_id INTEGER NOT NULL,
            alliances_json TEXT NOT NULL,
            PRIMARY KEY (season_id, frame_id)
        );
        "#,
        r#"
        CREATE TABLE timelapse_diplomacy_snapshots (
            season_id INTEGER NOT NULL,
            frame_id INTEGER NOT NULL,
            state_json TEXT NOT NULL,
            PRIMARY KEY (season_id, frame_id)
        );
        "#,
        r#"
        CREATE TABLE timelapse_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            tick_number INTEGER NOT NULL,
            kind TEXT NOT NULL,
            faction_a INTEGER,
            faction_b INTEGER,
            payload_json TEXT NOT NULL DEFAULT '{}',
            created_at TEXT NOT NULL
        );
        "#,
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
            alliances_json TEXT NOT NULL DEFAULT '[]',
            max_layers INTEGER NOT NULL DEFAULT 10,
            assimilation_required_ticks INTEGER NOT NULL DEFAULT 10,
            diplomacy_state_json TEXT NOT NULL DEFAULT '',
            last_event_id INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );
        "#,
        r#"
        CREATE TABLE faction_history (
            season_id INTEGER NOT NULL,
            faction_id INTEGER NOT NULL,
            name TEXT NOT NULL,
            color_id INTEGER NOT NULL,
            PRIMARY KEY (season_id, faction_id)
        );
        "#,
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
            created_at TEXT NOT NULL,
            UNIQUE (season_id, name),
            UNIQUE (season_id, color_id)
        );
        "#,
        r#"
        CREATE TABLE faction_members (
            faction_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            is_vice_leader INTEGER NOT NULL DEFAULT 0,
            joined_at TEXT NOT NULL,
            PRIMARY KEY (faction_id, user_id)
        );
        "#,
        r#"
        CREATE TABLE faction_join_requests (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            faction_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            invalidated_reason TEXT,
            invalidated_faction_name TEXT,
            created_at TEXT NOT NULL,
            UNIQUE (faction_id, user_id)
        );
        "#,
        r#"
        CREATE TABLE faction_create_cooldowns (
            season_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            remaining_ticks INTEGER NOT NULL CHECK (remaining_ticks > 0),
            PRIMARY KEY (season_id, user_id)
        );
        "#,
        r#"
        CREATE TABLE faction_join_request_cooldowns (
            season_id INTEGER NOT NULL,
            faction_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            expires_at_unix INTEGER NOT NULL,
            PRIMARY KEY (season_id, faction_id, user_id)
        );
        "#,
        r#"
        CREATE TABLE diplomacy_wars (
            season_id INTEGER NOT NULL,
            faction_a INTEGER NOT NULL,
            faction_b INTEGER NOT NULL,
            attacker_faction_id INTEGER,
            faction_a_captures INTEGER NOT NULL DEFAULT 0,
            faction_b_captures INTEGER NOT NULL DEFAULT 0,
            started_at TEXT NOT NULL,
            war_id INTEGER,
            PRIMARY KEY (season_id, faction_a, faction_b)
        );
        "#,
        r#"
        CREATE TABLE ceasefire_proposals (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            from_faction_id INTEGER NOT NULL,
            to_faction_id INTEGER NOT NULL,
            proposed_by INTEGER NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE (season_id, from_faction_id, to_faction_id)
        );
        "#,
        r#"
        CREATE TABLE diplomacy_truces (
            season_id INTEGER NOT NULL,
            faction_a INTEGER NOT NULL,
            faction_b INTEGER NOT NULL,
            remaining_ticks INTEGER NOT NULL CHECK (remaining_ticks > 0),
            started_at TEXT NOT NULL,
            PRIMARY KEY (season_id, faction_a, faction_b)
        );
        "#,
        r#"
        CREATE TABLE cession_proposals (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            from_faction_id INTEGER NOT NULL,
            to_faction_id INTEGER NOT NULL,
            proposed_by INTEGER NOT NULL,
            direction TEXT NOT NULL DEFAULT 'offer',
            mode TEXT NOT NULL,
            target_spans TEXT NOT NULL DEFAULT '[]',
            cell_count INTEGER NOT NULL DEFAULT 0,
            core_count INTEGER NOT NULL DEFAULT 0,
            bbox_json TEXT NOT NULL DEFAULT 'null',
            created_at TEXT NOT NULL,
            UNIQUE (season_id, from_faction_id, to_faction_id, direction)
        );
        "#,
        r#"
        CREATE TABLE push_subscriptions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            endpoint TEXT NOT NULL UNIQUE,
            p256dh TEXT NOT NULL,
            auth TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        "#,
        r#"
        CREATE INDEX idx_push_subscriptions_user_id ON push_subscriptions(user_id);
        "#,
        r#"
        CREATE TABLE user_notifications (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            season_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            kind TEXT NOT NULL,
            title TEXT NOT NULL,
            message TEXT NOT NULL,
            action_kind TEXT,
            action_target_id INTEGER,
            highlight_cells TEXT,
            is_read INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
        "#,
        r#"
        CREATE INDEX idx_user_notifications_user_season_id
            ON user_notifications(user_id, season_id, id DESC);
        "#,
        r#"
        CREATE INDEX idx_user_notifications_user_season_unread
            ON user_notifications(user_id, season_id, is_read, id DESC);
        "#,
        r#"
        CREATE INDEX idx_user_notifications_season_action
            ON user_notifications(season_id, action_kind, action_target_id, is_read);
        "#,
        r#"
        CREATE TABLE timelapse_archives (
            season_id INTEGER PRIMARY KEY,
            season_number INTEGER NOT NULL,
            start_unix INTEGER NOT NULL,
            end_unix INTEGER NOT NULL,
            max_layers INTEGER NOT NULL,
            assimilation_required_ticks INTEGER NOT NULL,
            retained INTEGER NOT NULL DEFAULT 1
        );
        "#,
        "CREATE TABLE alliances (id INTEGER PRIMARY KEY AUTOINCREMENT, season_id INTEGER NOT NULL,
         name TEXT NOT NULL, color_id INTEGER NOT NULL, UNIQUE(season_id,name), UNIQUE(season_id,color_id))",
        // 委譲先を優先し、未指定または脱退・滅亡後は加盟順で盟主を決める。
        "CREATE TABLE alliance_members (id INTEGER PRIMARY KEY AUTOINCREMENT, season_id INTEGER NOT NULL,
         alliance_id INTEGER NOT NULL, faction_id INTEGER NOT NULL, designated INTEGER NOT NULL DEFAULT 0, UNIQUE(season_id,faction_id))",
        "CREATE INDEX idx_alliance_members ON alliance_members(alliance_id,id)",
        "CREATE TABLE alliance_invites (id INTEGER PRIMARY KEY AUTOINCREMENT, season_id INTEGER NOT NULL,
         alliance_id INTEGER NOT NULL, faction_id INTEGER NOT NULL, UNIQUE(alliance_id,faction_id))",
        "CREATE INDEX idx_alliance_invites ON alliance_invites(season_id,faction_id)",
        "CREATE TRIGGER remove_alliance_faction AFTER DELETE ON factions BEGIN
           DELETE FROM alliance_invites WHERE season_id=OLD.season_id AND faction_id=OLD.id;
           DELETE FROM alliance_members WHERE season_id=OLD.season_id AND faction_id=OLD.id;
         END",
        "CREATE TRIGGER remove_empty_alliance AFTER DELETE ON alliance_members BEGIN
           DELETE FROM alliances WHERE id=OLD.alliance_id AND NOT EXISTS
             (SELECT 1 FROM alliance_members WHERE alliance_id=OLD.alliance_id);
         END",
        "CREATE TRIGGER remove_alliance_invites AFTER DELETE ON alliances BEGIN
           DELETE FROM alliance_invites WHERE alliance_id=OLD.id;
         END",
        "CREATE INDEX idx_war_group ON diplomacy_wars(war_id)",
        "CREATE TABLE campaigns(id INTEGER PRIMARY KEY AUTOINCREMENT,season_id INTEGER NOT NULL,
          origin INTEGER, target INTEGER, started_at TEXT NOT NULL, attack_name TEXT, defense_name TEXT)",
        "CREATE INDEX idx_campaign_season ON campaigns(season_id)",
        "CREATE TABLE war_members(war_id INTEGER NOT NULL, fid INTEGER NOT NULL, name TEXT NOT NULL,
          seat INTEGER, attacking INTEGER NOT NULL, joined INTEGER NOT NULL, captured INTEGER NOT NULL DEFAULT 0,
          lost INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(war_id,fid))",
        "CREATE INDEX idx_war_fid ON war_members(fid,war_id)",
        "CREATE INDEX idx_war_seat ON war_members(seat)",
        "CREATE TABLE war_wait(war_id INTEGER NOT NULL, attacker INTEGER NOT NULL, defender INTEGER NOT NULL,
          PRIMARY KEY(war_id,attacker,defender))",
        "CREATE TABLE war_offers(id INTEGER PRIMARY KEY AUTOINCREMENT,war_id INTEGER NOT NULL,
          sender INTEGER NOT NULL, recipient INTEGER NOT NULL, UNIQUE(war_id,sender))",
        ALLIANCE_COOLDOWNS,
        WAR_ROSTER,
        "CREATE VIEW war_joint AS SELECT w.war_id,w.faction_a,w.faction_b,
          a.representative rep_a,b.representative rep_b
          FROM diplomacy_wars w JOIN war_roster a ON a.war_id=w.war_id AND a.fid=w.faction_a
          JOIN war_roster b ON b.war_id=w.war_id AND b.fid=w.faction_b
          WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
            AND (a.seat IS NULL OR a.alliance_id IS NOT NULL)
            AND (b.seat IS NULL OR b.alliance_id IS NOT NULL)
            AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)",
        "CREATE TRIGGER clear_campaign AFTER DELETE ON campaigns BEGIN
          DELETE FROM war_members WHERE war_id=OLD.id;
          DELETE FROM war_offers WHERE war_id=OLD.id;
          DELETE FROM war_wait WHERE war_id=OLD.id;
         END",
        // 削除後は war_joint から消えるため、削除前に一括停戦の対象か判定する。
        "CREATE TRIGGER invalidate_joint_offer BEFORE DELETE ON diplomacy_wars
          WHEN OLD.war_id IS NOT NULL BEGIN
          DELETE FROM war_offers WHERE war_id=OLD.war_id AND EXISTS(
            SELECT 1 FROM war_joint WHERE war_id=OLD.war_id
              AND faction_a=OLD.faction_a AND faction_b=OLD.faction_b);
         END",
        "CREATE TRIGGER archive_war AFTER DELETE ON diplomacy_wars WHEN OLD.war_id IS NOT NULL BEGIN
          UPDATE war_members SET captured=captured+OLD.faction_a_captures,lost=lost+OLD.faction_b_captures
            WHERE war_id=OLD.war_id AND fid=OLD.faction_a;
          UPDATE war_members SET captured=captured+OLD.faction_b_captures,lost=lost+OLD.faction_a_captures
            WHERE war_id=OLD.war_id AND fid=OLD.faction_b;
          DELETE FROM war_wait WHERE war_id=OLD.war_id AND attacker=OLD.attacker_faction_id
            AND NOT EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=OLD.war_id AND attacker_faction_id=OLD.attacker_faction_id);
          DELETE FROM campaigns WHERE id=OLD.war_id AND NOT EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=OLD.war_id);
         END",
        INVALIDATE_LEAVING_PAIR,
        INVALIDATE_WAR_OFFERS_TRIGGER,
    ];

    for sql in statements {
        sqlx::query(sql).execute(&mut *tx).await?;
    }

    for idx_sql in [
        "CREATE INDEX idx_player_logs_season_cat ON player_logs (season_id, category, id DESC);",
        "CREATE INDEX idx_timelapse_season ON timelapse_frames (season_id, id ASC);",
        "CREATE INDEX idx_timelapse_events_season_id ON timelapse_events (season_id, id);",
        "CREATE INDEX idx_timelapse_pending_captures_order ON timelapse_pending_captures (season_id, capture_seq, id);",
        "CREATE INDEX idx_sessions_user_id ON sessions (user_id);",
        "CREATE INDEX idx_sessions_expires_at_unix ON sessions (expires_at_unix);",
        "CREATE INDEX idx_admin_sessions_admin_id ON admin_sessions (admin_id);",
        "CREATE INDEX idx_admin_sessions_expires_at_unix ON admin_sessions (expires_at_unix);",
        "CREATE INDEX idx_faction_join_requests_user_id ON faction_join_requests (user_id);",
        "CREATE INDEX idx_factions_season_order ON factions (season_id, territory_count DESC, core_count DESC, id ASC);",
        "CREATE INDEX idx_player_logs_season_id ON player_logs (season_id, id DESC);",
        "CREATE INDEX idx_player_logs_season_fac_nz ON player_logs (season_id, faction_id, id DESC) WHERE faction_id != 0;",
        "CREATE INDEX idx_player_logs_season_user_nz ON player_logs (season_id, user_id, id DESC) WHERE user_id != 0;",
        "CREATE INDEX idx_player_logs_season_actor_nz ON player_logs (season_id, actor_user_id, id DESC) WHERE actor_user_id != 0;",
        "CREATE INDEX idx_player_logs_season_target_fac_nz ON player_logs (season_id, target_faction_id, id DESC) WHERE target_faction_id != 0;",
        "CREATE INDEX idx_player_logs_season_non_terr ON player_logs (season_id, id DESC) WHERE category != 'territory';",
        "CREATE INDEX idx_player_logs_season_private ON player_logs (season_id, id DESC) WHERE visibility != 0;",
        "CREATE INDEX idx_player_logs_private_id ON player_logs (id DESC) WHERE visibility != 0;",
        "CREATE INDEX idx_users_faction_id ON users (faction_id) WHERE faction_id != 0;",
        "CREATE INDEX idx_faction_members_user_id ON faction_members (user_id);",
        "CREATE INDEX idx_faction_join_request_cooldowns_season_user ON faction_join_request_cooldowns (season_id, user_id);",
        "CREATE INDEX idx_cession_proposals_season ON cession_proposals (season_id, id DESC);",
        "CREATE INDEX idx_cession_proposals_to ON cession_proposals (season_id, to_faction_id);",
        "CREATE INDEX idx_diplomacy_wars_season_b ON diplomacy_wars (season_id, faction_b);",
    ] {
        sqlx::query(idx_sql).execute(&mut *tx).await?;
    }

    let defaults = serde_json::to_string(&crate::board::GameRulesConfig::default())
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    sqlx::query("INSERT INTO game_settings (key, value, updated_at) VALUES ('game_rules', ?, CURRENT_TIMESTAMP)")
        .bind(defaults)
        .execute(&mut *tx)
        .await?;

    migrate_schema(&mut tx).await?;
    tx.commit().await
}

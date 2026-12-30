use super::SCHEMA_VERSION;
use sqlx::SqliteConnection;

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

// 同名の壊れた表・トリガーを IF NOT EXISTS で見逃さない。
async fn validate_split_schema(conn: &mut SqliteConnection, version: i64) -> Result<(), sqlx::Error> {
    let invalid = |name: &str| sqlx::Error::Protocol(format!("DB構造が不正です (user_version={version}, {name})"));
    let keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pragma_table_xinfo('alliance_cooldowns')
         WHERE upper(type)='INTEGER' AND [notnull]=1 AND hidden=0 AND
         ((name='season_id' AND pk=1) OR (name='faction_id' AND pk=2) OR (name='remaining_ticks' AND pk=0))")
        .fetch_one(&mut *conn).await?;
    if keys != 3 { return Err(invalid("alliance_cooldowns")); }
    let ban: Option<(String,i64,Option<String>,i64)> = sqlx::query_as(
        "SELECT type,[notnull],dflt_value,hidden FROM pragma_table_xinfo('alliance_cooldowns') WHERE name='ban_ticks'")
        .fetch_optional(&mut *conn).await?;
    if let Some((ty,nn,default,hidden)) = &ban {
        if !ty.eq_ignore_ascii_case("INTEGER") || *nn != 1 || default.as_deref()!=Some("0") || *hidden!=0 {
            return Err(invalid("alliance_cooldowns.ban_ticks"));
        }
    }
    let normalize = |s: &str| s.replace("IF NOT EXISTS ", "").split_whitespace()
        .collect::<String>().to_ascii_lowercase();
    let mut found = 0;
    for &ddl in super::PEACE_SCHEMA {
        let name = ddl.split_once("IF NOT EXISTS ").unwrap().1
            .split(['(', ' ']).next().unwrap();
        let saved: Option<String> = sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name=? COLLATE NOCASE")
            .bind(name).fetch_optional(&mut *conn).await?;
        if let Some(sql) = saved {
            if normalize(&sql) != normalize(ddl) { return Err(invalid(name)); }
            found += 1;
        }
    }
    let peace = found == super::PEACE_SCHEMA.len();
    if found != 0 && !peace { return Err(invalid("peace_demands / peace_signatures")); }
    if (version == 44 && !peace && ban.is_none()) || (version >= 45 && (!peace || ban.is_none())) {
        return Err(invalid("peace_demands / alliance_cooldowns.ban_ticks"));
    }
    Ok(())
}

pub(super) async fn validate_existing_db_structure(
    conn: &mut SqliteConnection,
    version: i64,
) -> Result<(), sqlx::Error> {
    let existing_objects: std::collections::HashSet<(String, String)> = sqlx::query_as(
        "SELECT type, name FROM sqlite_master WHERE type IN ('table', 'view', 'trigger', 'index')",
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
    if version >= 18 {
        for (kind, name) in [
            ("table", "faction_member_gen_seq"),
            ("trigger", "assign_faction_member_gen"),
        ] {
            if !existing_objects.contains(&(kind.to_string(), name.to_string())) {
                missing.push(format!("{kind}:{name}"));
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
    if version >= 45 {
        for (kind, name) in [
            ("table", "peace_demands"), ("table", "peace_signatures"), ("index", "peace_offer"),
            ("trigger", "clear_peace_campaign"), ("trigger", "clear_peace_front"),
            ("trigger", "clear_peace_offer"), ("trigger", "clear_peace_signatures"),
        ] {
            if !existing_objects.contains(&(kind.to_string(), name.to_string())) {
                missing.push(format!("{kind}:{name}"));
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
    if version >= 12 {
        required_columns.push(("users", "auto_paint_versions"));
    }
    if version >= 22 {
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
    if version >= 18 {
        required_columns.push(("faction_members", "joined_gen"));
        required_columns.push(("faction_member_gen_seq", "next_gen"));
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
    if version >= 32 {
        required_columns.push(("cession_proposals", "agreed_debt_floor"));
    }
    if version >= 35 {
        required_columns.extend([
            ("war_members", "defense_protectorate_id"),
            ("war_members", "defense_suzerain_fid"),
        ]);
    }
    if version >= 40 {
        required_columns.push(("user_notifications", "proposal_id"));
    }
    if version >= 41 {
        super::war_roster::validate_war_roster(conn, version).await?;
    }
    if version >= 43 {
        validate_split_schema(conn, version).await?;
    }
    if version >= 43 {
        required_columns.push(("war_offers", "terms_json"));
    }
    if version >= 45 {
        for column in ["id","war_id","author","target","own_rep","enemy_rep","terms_json","adopted","agreed","offer_id"] {
            required_columns.push(("peace_demands", column));
        }
        for column in ["schedule_id","a","b"] {
            required_columns.push(("peace_signatures", column));
        }
    }
    if version >= 47 {
        required_columns.push(("factions", "auto_ap_version"));
    }
    if version >= 46 {
        required_columns.extend([("factions", "auto_ap_charge"), ("factions", "auto_ap_reserve")]);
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
    if version >= 18 {
        let next_gen_row: Option<(String, Option<i64>)> = sqlx::query_as(
            "SELECT typeof(next_gen), CASE WHEN typeof(next_gen) = 'integer' THEN next_gen ELSE NULL END \
             FROM faction_member_gen_seq WHERE id = 1",
        )
        .fetch_optional(&mut *conn)
        .await?;
        let Some((val_type, next_gen_opt)) = next_gen_row else {
            return Err(sqlx::Error::Protocol(format!(
                "DBの必須行が不足しています (user_version={version}, missing=faction_member_gen_seq[id=1])。破損または不完全な復元DBの可能性があります"
            )));
        };
        if val_type != "integer" || !matches!(next_gen_opt, Some(n) if n >= 1) {
            return Err(sqlx::Error::Protocol(format!(
                "DBの加入採番器が不正です (user_version={version}, table=faction_member_gen_seq, next_gen_type={val_type}, next_gen={next_gen_opt:?})。破損または不完全な復元DBの可能性があります"
            )));
        }
    }
    Ok(())
}

pub(in crate::db) async fn is_empty_db(conn: &mut SqliteConnection) -> Result<bool, sqlx::Error> {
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
pub(crate) const PERSISTENT_DATA_TABLES: &[&str] = &[
    "peace_demands",
    "peace_signatures",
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
    "admin_ap_grant_ops",
    "admin_seed_factions_ops",
    "admin_timelapse_capture_ops",
];

/// 初回起動途中で書き込み得る起動メタデータキー（これらのみが残る DB は初回再試行を許可する）
pub(crate) const STARTUP_METADATA_ONLY_KEYS: &[&str] = &[
    "game_rules",
    "point_settlement_elapsed_ticks",
    "admin_auth_fingerprint",
    "server_boot_epoch",
    "vapid_public_key",
    "vapid_private_key",
];

/// 読み取り専用接続上で、既存 DB に起動メタデータ以外の実データが存在するか判定する（旧スキーマで未作成のテーブルは安全にスキップする）
pub(crate) async fn has_persistent_db_data_readonly(
    conn: &mut SqliteConnection,
) -> Result<bool, sqlx::Error> {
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
        let exists: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).fetch_one(&mut *conn).await?;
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

    if existing_tables.contains("faction_member_gen_seq") {
        let has_progressed_gen: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM faction_member_gen_seq WHERE id = 1 AND next_gen != 1)",
        )
        .fetch_one(&mut *conn)
        .await?;
        if has_progressed_gen {
            return Ok(true);
        }
    }

    if existing_tables.contains("game_settings") {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM game_settings")
            .fetch_all(&mut *conn)
            .await?;
        for (key, value) in rows {
            if !STARTUP_METADATA_ONLY_KEYS.contains(&key.as_str()) {
                return Ok(true);
            }
            // 決算時計の初期値は 0。進行済みの値だけが残っている場合は過去の稼働痕跡として扱う。
            if key == "point_settlement_elapsed_ticks" && value.trim() != "0" {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// WAL 切替・スキーマ移行の前に読み取り専用接続で既存 DB の整合性を事前検査する。
/// `require_season_id` が true のとき、実データが存在するにもかかわらず `last_active_season_id` が欠落・破損している DB を
/// DB ヘッダ書き換え（WAL 切替）やマイグレーションより前で拒否する。
pub(in crate::db) async fn preflight_existing_db_readonly(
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

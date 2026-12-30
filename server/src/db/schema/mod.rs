mod migrations;
mod preflight;
mod war_roster;

use super::begin_immediate;
use migrations::{
    migrate_schema_v18_to_v30, migrate_schema_v1_to_v17, migrate_schema_v31, migrate_schema_v32,
};
pub(in crate::db) use preflight::{is_empty_db, preflight_existing_db_readonly};
pub(crate) use preflight::{has_persistent_db_data_readonly, PERSISTENT_DATA_TABLES};
use sqlx::{SqliteConnection, SqlitePool};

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
pub(self) const INVALIDATE_LEAVING_PAIR: &str = "CREATE TRIGGER invalidate_leaving_pair BEFORE DELETE ON alliance_members BEGIN
          DELETE FROM war_offers WHERE war_id IN (
            SELECT p.war_id FROM war_members p JOIN war_joint j ON j.war_id=p.war_id
             WHERE p.seat=OLD.id AND p.fid IN (j.faction_a,j.faction_b)
          );
         END";

pub(self) const INVALIDATE_WAR_OFFERS_TRIGGER: &str = "CREATE TRIGGER invalidate_war_offers AFTER DELETE ON alliance_members BEGIN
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
// v32: cession_proposals に agreed_debt_floor（併合要求時に受取側が同意した負債下限額）を追加。
// v33: war_offers の複数相手提案・signed_camps・resolved_schedules を追加（合意時の同盟を固定）。
// v34: 統合戦争履歴を配列で保存し、文字列形式を読めない旧版への切り戻しを防ぐ。
// v35: war_members に防衛任意参戦の根拠 (defense_protectorate_id, defense_suzerain_fid) を追加し、保護解除後の旧防衛招待を失効可能にする。
// v36: 停戦予約(ceasefire_schedules)単位で署名時の両陣営を固定する signed_schedule_camps へ移行。
// v37: 一括停戦の予約ごとに合意対象と両席を保存する。
// v38: 復旧後の生存席から実交戦・待機双方の署名範囲を解決する。
// v39: 自動塗りを温存方式に統一し、割合設定を100 AP温存へ移行する。
// v40: 要対応通知に提案ごとの識別子を保存する。旧通知の識別子は推測しない。
// v41 は参戦要請の最終送信時刻と宗主国加盟席の二系列。v42 から両方を必須とする。
// v42: 途中加盟による保護国防衛の任意参戦席だけ、招待元の宗主国加盟席を固定する。
// v43: 一括停戦提案に条件を保存する。従来の提案は無条件。
// v44 は加入禁止と講和会議の二系列が存在する。v45 で両方を必須化する。
pub(in crate::db) const SCHEMA_VERSION: i64 = 47;

const PEACE_SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS peace_demands(
        id INTEGER PRIMARY KEY AUTOINCREMENT, war_id INTEGER NOT NULL,
        author INTEGER NOT NULL, target INTEGER NOT NULL,
        own_rep INTEGER NOT NULL, enemy_rep INTEGER NOT NULL,
        terms_json TEXT NOT NULL, adopted INTEGER NOT NULL DEFAULT 0,
        agreed INTEGER NOT NULL DEFAULT 0, offer_id INTEGER,
        UNIQUE(war_id,author,target))",
    "CREATE TABLE IF NOT EXISTS peace_signatures(schedule_id INTEGER NOT NULL, a INTEGER NOT NULL, b INTEGER NOT NULL,
        PRIMARY KEY(schedule_id,a,b))",
    "CREATE TRIGGER IF NOT EXISTS clear_peace_signatures AFTER DELETE ON ceasefire_schedules BEGIN
        DELETE FROM peace_signatures WHERE schedule_id=OLD.rowid; END",
    "CREATE INDEX IF NOT EXISTS peace_offer ON peace_demands(offer_id)",
    "CREATE TRIGGER IF NOT EXISTS clear_peace_campaign AFTER DELETE ON campaigns BEGIN
        DELETE FROM peace_demands WHERE war_id=OLD.id; END",
    "CREATE TRIGGER IF NOT EXISTS clear_peace_offer AFTER DELETE ON war_offers BEGIN
        DELETE FROM peace_demands WHERE offer_id=OLD.id; END",
    "CREATE TRIGGER IF NOT EXISTS clear_peace_front AFTER DELETE ON diplomacy_wars BEGIN
        DELETE FROM peace_demands WHERE war_id=OLD.war_id AND offer_id IS NULL AND author IN (OLD.faction_a,OLD.faction_b)
            AND target IN (OLD.faction_a,OLD.faction_b); END",
];

// v6 以前の延長済みセッションだけ期限を短縮し、以降の定期削除は保存期限の索引で絞る。
pub(self) async fn normalize_user_session_expiries(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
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
    if version < 32 {
        migrate_schema_v32(conn).await?;
    }
    if version < 33 {
        migrations::migrate_schema_v33(conn).await?;
    }
    if version < 34 {
        migrations::migrate_schema_v34(conn).await?;
    }
    if version < 35 {
        migrations::migrate_schema_v35(conn).await?;
    }
    if version < 36 {
        migrations::migrate_schema_v36(conn).await?;
    }
    if version < 37 {
        migrations::migrate_schema_v37(conn).await?;
    }
    if version < 38 {
        migrations::migrate_schema_v38(conn).await?;
    }
    if version < 39 {
        migrations::migrate_schema_v39(conn).await?;
    }
    if version < 40 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('user_notifications') WHERE name='proposal_id')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE user_notifications ADD COLUMN proposal_id INTEGER")
                .execute(&mut *conn).await?;
        }
    }
    if version < 42 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('war_members') WHERE name='join_requested_at_ms')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE war_members ADD COLUMN join_requested_at_ms INTEGER")
                .execute(&mut *conn).await?;
        }
        migrations::migrate_schema_v41(conn).await?;
    }
    if version < 43 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('war_offers') WHERE name='terms_json')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE war_offers ADD COLUMN terms_json TEXT NOT NULL DEFAULT '[]'")
                .execute(&mut *conn).await?;
        }
    }
    // v44: 通常の脱退待機と停戦による加入禁止は独立して満了する。
    if version < 45 {
        for &sql in PEACE_SCHEMA {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('alliance_cooldowns') WHERE name='ban_ticks')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE alliance_cooldowns ADD COLUMN ban_ticks INTEGER NOT NULL DEFAULT 0")
                .execute(&mut *conn).await?;
        }
    }
    if version < 46 {
        for (column, sql) in [
            ("auto_ap_charge", "ALTER TABLE factions ADD COLUMN auto_ap_charge INTEGER NOT NULL DEFAULT 0 CHECK(auto_ap_charge IN (0,1))"),
            ("auto_ap_reserve", "ALTER TABLE factions ADD COLUMN auto_ap_reserve INTEGER NOT NULL DEFAULT 0 CHECK(auto_ap_reserve BETWEEN 0 AND 9007199254740991)"),
        ] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('factions') WHERE name=?)",
            ).bind(column).fetch_one(&mut *conn).await?;
            if !exists {
                sqlx::query(sql).execute(&mut *conn).await?;
            }
        }
    }
    if version < 47 {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('factions') WHERE name='auto_ap_version')",
        ).fetch_one(&mut *conn).await?;
        if !exists {
            sqlx::query("ALTER TABLE factions ADD COLUMN auto_ap_version INTEGER NOT NULL DEFAULT 0 CHECK(auto_ap_version >= 0)")
                .execute(&mut *conn).await?;
        }
    }
    if version < SCHEMA_VERSION {
        preflight::validate_existing_db_structure(conn, SCHEMA_VERSION).await?;
        sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA user_version = {SCHEMA_VERSION}")))
            .execute(conn)
            .await?;
    }
    Ok(())
}

pub(in crate::db) async fn create_schema(pool: &SqlitePool) -> Result<(), sqlx::Error> {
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
            auto_paint_ap_mode TEXT NOT NULL DEFAULT 'reserve',
            auto_paint_reserve_ap INTEGER NOT NULL DEFAULT 100,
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
            agreed_debt_floor INTEGER,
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
            proposal_id INTEGER,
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

use super::super::INVALIDATE_WAR_OFFERS_TRIGGER;
use crate::db::wars;
use sqlx::SqliteConnection;

async fn ensure_campaign_history_entrants_column(
    conn: &mut SqliteConnection,
) -> Result<(), sqlx::Error> {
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
    Ok(())
}

pub(in crate::db::schema) async fn migrate_schema_v18_to_v30(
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
            wars::record_expansion(conn, war, None, &[]).await?;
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
        // 正規 v19 (4dc048c4) の campaign_history には entrants 列がないため、
        // 戦役統合のバックフィル (merge_related -> save_event) より前に追加する。
        ensure_campaign_history_entrants_column(conn).await?;
        let seasons = sqlx::query_scalar::<_, i64>("SELECT DISTINCT season_id FROM campaigns")
            .fetch_all(&mut *conn).await?;
        for season in seasons {
            wars::merge_related(conn, season, None, None).await?;
        }
    }
    if version < 21 {
        ensure_campaign_history_entrants_column(conn).await?;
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
            let has_col: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name = ?)"
            )
            .bind(table)
            .bind(col)
            .fetch_one(&mut *conn)
            .await?;
            if !has_col {
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE {table} ADD COLUMN {col} {col_def}")))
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
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE {table} ADD COLUMN terms_json TEXT NOT NULL DEFAULT '[]'"
                )))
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
                sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE factions ADD COLUMN {col} {def}")))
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

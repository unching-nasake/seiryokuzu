mod v18_to_v30;
mod v1_to_v17;
mod v31;
mod v32;

pub(super) use v18_to_v30::migrate_schema_v18_to_v30;
pub(super) use v1_to_v17::migrate_schema_v1_to_v17;
pub(super) use v31::migrate_schema_v31;
pub(super) use v32::migrate_schema_v32;

// 合意時の同盟を固定する。単独勢力は署名時の勢力IDをそのまま使う。
pub(super) async fn migrate_schema_v33(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    for sql in [
        "CREATE TEMP TABLE offer_seq AS SELECT seq FROM sqlite_sequence WHERE name='war_offers'",
        "CREATE TEMP TABLE saved_offers AS SELECT id,war_id,sender,recipient,expires_tick,effective_tick FROM war_offers",
        "DROP TABLE war_offers",
        "CREATE TABLE war_offers(id INTEGER PRIMARY KEY AUTOINCREMENT,war_id INTEGER NOT NULL,
          sender INTEGER NOT NULL, recipient INTEGER NOT NULL, expires_tick INTEGER NOT NULL DEFAULT 0,
          effective_tick INTEGER NOT NULL DEFAULT 0, UNIQUE(war_id,sender,recipient))",
        "INSERT INTO war_offers SELECT * FROM saved_offers",
        "DROP TABLE saved_offers",
        "UPDATE sqlite_sequence SET seq=max(seq,coalesce((SELECT seq FROM offer_seq),0)) WHERE name='war_offers'",
        "DROP TABLE offer_seq",
        "CREATE INDEX idx_war_offers_expiry ON war_offers(expires_tick)",
        "DROP INDEX IF EXISTS idx_cf_joint",
        "CREATE UNIQUE INDEX idx_cf_joint ON ceasefire_schedules(war_id,min(sender,recipient),max(sender,recipient)) WHERE war_id>0",
        "DROP TRIGGER IF EXISTS invalidate_joint_offer",
        "CREATE TRIGGER invalidate_joint_offer BEFORE DELETE ON diplomacy_wars WHEN OLD.war_id IS NOT NULL BEGIN
          DELETE FROM war_offers WHERE war_id=OLD.war_id AND EXISTS(
            SELECT 1 FROM war_joint WHERE war_id=OLD.war_id AND faction_a=OLD.faction_a AND faction_b=OLD.faction_b
            AND rep_a IN (sender,recipient) AND rep_b IN (sender,recipient)); END",
        "DROP TRIGGER IF EXISTS invalidate_leaving_pair",
        "CREATE TRIGGER invalidate_leaving_pair BEFORE DELETE ON alliance_members BEGIN
          DELETE FROM war_offers WHERE EXISTS(
            SELECT 1 FROM war_members p JOIN war_joint j ON j.war_id=p.war_id
            WHERE p.war_id=war_offers.war_id AND p.seat=OLD.id AND p.fid IN (j.faction_a,j.faction_b)
            AND j.rep_a IN (sender,recipient) AND j.rep_b IN (sender,recipient)); END",
        "CREATE TABLE IF NOT EXISTS closed_opponents(war_id INTEGER, fid INTEGER, opponent INTEGER, PRIMARY KEY(war_id,fid,opponent))",
        "CREATE TRIGGER IF NOT EXISTS clear_closed AFTER DELETE ON campaigns BEGIN
           DELETE FROM closed_opponents WHERE war_id=OLD.id; END",
        "CREATE TABLE IF NOT EXISTS signed_camps(war_id INTEGER, signer INTEGER, alliance INTEGER, PRIMARY KEY(war_id,signer))",
        "CREATE TRIGGER IF NOT EXISTS clear_signed AFTER DELETE ON campaigns BEGIN
           DELETE FROM signed_camps WHERE war_id=OLD.id; END",
        "CREATE TRIGGER IF NOT EXISTS sign_camps AFTER INSERT ON ceasefire_schedules WHEN NEW.war_id>0 BEGIN
           INSERT OR REPLACE INTO signed_camps SELECT DISTINCT war_id,representative,alliance_id FROM war_roster
           WHERE war_id=NEW.war_id AND representative IN (NEW.sender,NEW.recipient); END",
        "INSERT OR IGNORE INTO signed_camps SELECT r.war_id,r.fid,r.alliance_id FROM war_roster r JOIN ceasefire_schedules s
           ON s.war_id=r.war_id AND r.fid IN (s.sender,s.recipient) WHERE r.alliance_id IS NOT NULL",
        "INSERT OR IGNORE INTO signed_camps SELECT DISTINCT r.war_id,r.representative,r.alliance_id FROM war_roster r
           JOIN ceasefire_schedules s ON s.war_id=r.war_id AND r.representative IN (s.sender,s.recipient)",
        "CREATE VIEW IF NOT EXISTS resolved_schedules AS SELECT s.*,
            CASE WHEN a.alliance IS NULL THEN sender ELSE (SELECT faction_id FROM alliance_members WHERE alliance_id=a.alliance ORDER BY designated DESC,id LIMIT 1) END rep1,
            CASE WHEN b.alliance IS NULL THEN recipient ELSE (SELECT faction_id FROM alliance_members WHERE alliance_id=b.alliance ORDER BY designated DESC,id LIMIT 1) END rep2
            FROM ceasefire_schedules s LEFT JOIN signed_camps a ON a.war_id=s.war_id AND a.signer=sender
            LEFT JOIN signed_camps b ON b.war_id=s.war_id AND b.signer=recipient",
    ] {
        sqlx::query(sql).execute(&mut *conn).await?;
    }
    Ok(())
}

// v33 の既存トリガーも置換する。最終ペアの戦績加算後、名簿削除前に配列として保存する。
pub(super) async fn migrate_schema_v34(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    sqlx::query("DROP TRIGGER IF EXISTS archive_group_member").execute(&mut *conn).await?;
    sqlx::query("CREATE TRIGGER archive_group_member BEFORE DELETE ON campaigns
             WHEN EXISTS(SELECT 1 FROM campaign_groups WHERE war_id=OLD.id) BEGIN
               UPDATE campaign_groups SET archived=json_object(
                 'id',OLD.id,'attacker',OLD.origin,'defender',OLD.target,'started_at',OLD.started_at,
                 'attack_name',OLD.attack_name,'defense_name',OLD.defense_name,
                 'history',json((SELECT json_group_array(json(event)) FROM
                            (SELECT event FROM campaign_events WHERE war_id=OLD.id ORDER BY id))),
                 'members',json((SELECT json_group_array(json_object(
                    'id',fid,'name',name,'attacking',attacking,'joined',joined,'alive',alive,
                    'leader',fid,'alliance_id',NULL,'captured',captured,'lost',lost))
                    FROM war_roster WHERE war_id=OLD.id AND joined)),
                 'waiting',json_array(),'offers',json_array())
               WHERE war_id=OLD.id;
               DELETE FROM campaign_groups WHERE parent=(SELECT parent FROM campaign_groups WHERE war_id=OLD.id)
                 AND NOT EXISTS(SELECT 1 FROM campaign_groups g WHERE g.parent=campaign_groups.parent AND g.archived IS NULL);
             END").execute(conn).await?;
    Ok(())
}

// 保護関係経由の防衛任意参戦招待に資格元の保護関係ID・宗主国を記録し、保護解除後に失効させる。
pub(super) async fn migrate_schema_v35(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    for (col, alter_sql) in [
        (
            "defense_protectorate_id",
            "ALTER TABLE war_members ADD COLUMN defense_protectorate_id INTEGER",
        ),
        (
            "defense_suzerain_fid",
            "ALTER TABLE war_members ADD COLUMN defense_suzerain_fid INTEGER",
        ),
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('war_members') WHERE name = ?)",
        )
        .bind(col)
        .fetch_one(&mut *conn)
        .await?;
        if !exists {
            sqlx::query(alter_sql)
                .execute(&mut *conn)
                .await?;
        }
    }
    // 既存 v34 以前の未参戦宗主国同盟員招待も、当該戦争の宗主国自動防衛行が1件だけ明確な場合に限り補完する。
    sqlx::query(
        "UPDATE war_members
         SET defense_protectorate_id = (
               SELECT s.protectorate_id FROM war_members s
               WHERE s.war_id = war_members.war_id AND s.attacking = 0 AND s.protectorate_id IS NOT NULL
               LIMIT 1
             ),
             defense_suzerain_fid = (
               SELECT s.fid FROM war_members s
               WHERE s.war_id = war_members.war_id AND s.attacking = 0 AND s.protectorate_id IS NOT NULL
               LIMIT 1
             )
         WHERE attacking = 0 AND joined = 0 AND protectorate_id IS NULL AND defense_protectorate_id IS NULL
           AND seat IS NOT NULL
           AND EXISTS (
             SELECT 1 FROM war_members s
             JOIN alliance_members am_s ON am_s.faction_id = s.fid
             JOIN alliance_members am_c ON am_c.id = war_members.seat AND am_c.alliance_id = am_s.alliance_id
             WHERE s.war_id = war_members.war_id AND s.attacking = 0 AND s.protectorate_id IS NOT NULL
               AND s.fid != war_members.fid
           )
           AND (
             SELECT COUNT(*) FROM war_members s
             WHERE s.war_id = war_members.war_id AND s.attacking = 0 AND s.protectorate_id IS NOT NULL
           ) = 1",
    )
    .execute(&mut *conn)
    .await?;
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
          (p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)) protectorate_active,
          (p.defense_protectorate_id IS NULL
            OR EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.defense_protectorate_id AND pr.suzerain_faction_id=p.defense_suzerain_fid)
            OR EXISTS(SELECT 1 FROM diplomacy_wars dw WHERE dw.season_id=c.season_id AND dw.war_id=p.war_id
                      AND (dw.faction_a=p.defense_suzerain_fid OR dw.faction_b=p.defense_suzerain_fid))
            OR EXISTS(SELECT 1 FROM war_wait ww WHERE ww.war_id=p.war_id AND ww.defender=p.defense_suzerain_fid)
          ) defense_invite_active
          FROM war_members p JOIN campaigns c ON c.id=p.war_id
          LEFT JOIN alliance_members m ON p.seat=m.id
          LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

// 停戦予約(ceasefire_schedules)単位で署名時の両陣営を固定し、同一署名者の別陣営署名が過去予約を上書きしないようにする。
pub(super) async fn migrate_schema_v36(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    for sql in [
        "CREATE TABLE IF NOT EXISTS signed_schedule_camps(
            schedule_rowid INTEGER NOT NULL,
            side INTEGER NOT NULL,
            alliance INTEGER,
            PRIMARY KEY(schedule_rowid, side)
        )",
        "DROP TRIGGER IF EXISTS clear_signed_schedule",
        "CREATE TRIGGER clear_signed_schedule AFTER DELETE ON ceasefire_schedules BEGIN
            DELETE FROM signed_schedule_camps WHERE schedule_rowid = OLD.rowid;
        END",
        "DROP TRIGGER IF EXISTS sign_camps",
        "CREATE TRIGGER sign_camps AFTER INSERT ON ceasefire_schedules WHEN NEW.war_id > 0 BEGIN
            INSERT OR REPLACE INTO signed_schedule_camps(schedule_rowid, side, alliance)
            SELECT NEW.rowid, 0, r.alliance_id
            FROM war_roster r
            WHERE r.war_id = NEW.war_id AND r.representative = NEW.sender
            ORDER BY (r.fid = NEW.sender) DESC, (r.alliance_id IS NULL) ASC, r.alliance_id ASC
            LIMIT 1;
            INSERT OR REPLACE INTO signed_schedule_camps(schedule_rowid, side, alliance)
            SELECT NEW.rowid, 1, r.alliance_id
            FROM war_roster r
            WHERE r.war_id = NEW.war_id AND r.representative = NEW.recipient
            ORDER BY (r.fid = NEW.recipient) DESC, (r.alliance_id IS NULL) ASC, r.alliance_id ASC
            LIMIT 1;
        END",
        // 旧 signed_camps は (war_id, signer) 単位で上書きされるため、同じ戦役内で単一予約にしか現れない署名者だけを安全に移行する。
        "INSERT OR IGNORE INTO signed_schedule_camps(schedule_rowid, side, alliance)
         SELECT s.rowid, 0, a.alliance
         FROM ceasefire_schedules s
         JOIN signed_camps a ON a.war_id = s.war_id AND a.signer = s.sender
         WHERE s.war_id > 0
           AND (SELECT COUNT(*) FROM ceasefire_schedules s2
                WHERE s2.war_id = s.war_id AND s.sender IN (s2.sender, s2.recipient)) = 1",
        "INSERT OR IGNORE INTO signed_schedule_camps(schedule_rowid, side, alliance)
         SELECT s.rowid, 1, b.alliance
         FROM ceasefire_schedules s
         JOIN signed_camps b ON b.war_id = s.war_id AND b.signer = s.recipient
         WHERE s.war_id > 0
           AND (SELECT COUNT(*) FROM ceasefire_schedules s2
                WHERE s2.war_id = s.war_id AND s.recipient IN (s2.sender, s2.recipient)) = 1",
        "DROP VIEW IF EXISTS resolved_schedules",
        "CREATE VIEW resolved_schedules AS SELECT s.*,
            CASE
                WHEN s.war_id = 0 THEN s.sender
                WHEN a.schedule_rowid IS NULL THEN NULL
                WHEN a.alliance IS NULL THEN s.sender
                ELSE (SELECT faction_id FROM alliance_members WHERE alliance_id = a.alliance ORDER BY designated DESC, id LIMIT 1)
            END rep1,
            CASE
                WHEN s.war_id = 0 THEN s.recipient
                WHEN b.schedule_rowid IS NULL THEN NULL
                WHEN b.alliance IS NULL THEN s.recipient
                ELSE (SELECT faction_id FROM alliance_members WHERE alliance_id = b.alliance ORDER BY designated DESC, id LIMIT 1)
            END rep2
         FROM ceasefire_schedules s
         LEFT JOIN signed_schedule_camps a ON a.schedule_rowid = s.rowid AND a.side = 0
         LEFT JOIN signed_schedule_camps b ON b.schedule_rowid = s.rowid AND b.side = 1",
    ] {
        sqlx::query(sql).execute(&mut *conn).await?;
    }
    Ok(())
}

// v37: 合意時の実交戦ペアと両席を固定する。v36以前の予約は保存済みの資格だけで解決する。
pub(super) async fn migrate_schema_v37(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    for sql in [
        "CREATE TABLE IF NOT EXISTS signed_schedule_pairs(
            schedule_rowid INTEGER NOT NULL, faction_a INTEGER NOT NULL, faction_b INTEGER NOT NULL,
            seat_a INTEGER, seat_b INTEGER, sender_is_a INTEGER NOT NULL,
            PRIMARY KEY(schedule_rowid, faction_a, faction_b)
        )",
        "DROP TRIGGER IF EXISTS sign_camps",
        "DROP TRIGGER IF EXISTS clear_signed_schedule",
        "CREATE TRIGGER clear_signed_schedule AFTER DELETE ON ceasefire_schedules BEGIN
            DELETE FROM signed_schedule_camps WHERE schedule_rowid=OLD.rowid;
            DELETE FROM signed_schedule_pairs WHERE schedule_rowid=OLD.rowid;
         END",
        "CREATE TRIGGER sign_camps AFTER INSERT ON ceasefire_schedules WHEN NEW.war_id>0 BEGIN
            INSERT INTO signed_schedule_pairs
            SELECT NEW.rowid,j.fa,j.fb,a.seat,b.seat,a.representative=NEW.sender
            FROM (
                SELECT faction_a fa,faction_b fb FROM war_joint WHERE war_id=NEW.war_id
                UNION
                SELECT min(attacker,defender),max(attacker,defender) FROM war_wait WHERE war_id=NEW.war_id
            ) j
            JOIN war_roster a ON a.war_id=NEW.war_id AND a.fid=j.fa
            JOIN war_roster b ON b.war_id=NEW.war_id AND b.fid=j.fb
            WHERE (a.seat IS NULL OR a.alliance_id IS NOT NULL)
              AND (b.seat IS NULL OR b.alliance_id IS NOT NULL)
              AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)
              AND ((a.representative=NEW.sender AND b.representative=NEW.recipient)
                OR (b.representative=NEW.sender AND a.representative=NEW.recipient));
         END",
    ] {
        sqlx::query(sql).execute(&mut *conn).await?;
    }
    Ok(())
}

// v38: 署名の両席を現役代表に解決し、実交戦と防衛待機を同じ条件で扱う。
pub(super) async fn migrate_schema_v38(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE VIEW IF NOT EXISTS live_alliance_members AS
        SELECT m.* FROM alliance_members m JOIN factions f ON f.id=m.faction_id
        AND f.season_id=m.season_id WHERE f.is_extinct=0")
        .execute(&mut *conn).await?;
    // war_roster は最後に v41 で更新する。
    for sql in [
        "DROP VIEW IF EXISTS joint_fronts",
        "CREATE VIEW joint_fronts AS
         SELECT * FROM war_joint
         UNION ALL
         SELECT w.war_id,min(w.attacker,w.defender),max(w.attacker,w.defender),
                a.representative,b.representative
         FROM war_wait w
         JOIN war_roster a ON a.war_id=w.war_id AND a.fid=min(w.attacker,w.defender)
         JOIN war_roster b ON b.war_id=w.war_id AND b.fid=max(w.attacker,w.defender)
         WHERE a.representative IS NOT NULL AND b.representative IS NOT NULL
           AND (a.seat IS NULL OR a.alliance_id IS NOT NULL)
           AND (b.seat IS NULL OR b.alliance_id IS NOT NULL)
           AND (a.alliance_id IS NOT NULL OR b.alliance_id IS NOT NULL)",
        "DROP VIEW IF EXISTS resolved_schedules",
        "CREATE VIEW resolved_schedules AS
         SELECT s.*, NULL AS signed_pairs,
            CASE
                WHEN s.war_id = 0 THEN s.sender
                WHEN a.schedule_rowid IS NULL THEN NULL
                WHEN a.alliance IS NULL THEN (SELECT id FROM factions WHERE id=s.sender AND season_id=s.season_id AND is_extinct=0)
                ELSE (SELECT faction_id FROM live_alliance_members WHERE alliance_id = a.alliance ORDER BY designated DESC, id LIMIT 1)
            END rep1,
            CASE
                WHEN s.war_id = 0 THEN s.recipient
                WHEN b.schedule_rowid IS NULL THEN NULL
                WHEN b.alliance IS NULL THEN (SELECT id FROM factions WHERE id=s.recipient AND season_id=s.season_id AND is_extinct=0)
                ELSE (SELECT faction_id FROM live_alliance_members WHERE alliance_id = b.alliance ORDER BY designated DESC, id LIMIT 1)
            END rep2
         FROM ceasefire_schedules s
         LEFT JOIN signed_schedule_camps a ON a.schedule_rowid = s.rowid AND a.side = 0
         LEFT JOIN signed_schedule_camps b ON b.schedule_rowid = s.rowid AND b.side = 1
         WHERE NOT EXISTS(SELECT 1 FROM signed_schedule_pairs p WHERE p.schedule_rowid=s.rowid)
         UNION ALL
         SELECT s.*,(SELECT json_group_array(json_array(sp.faction_a,sp.faction_b))
            FROM signed_schedule_pairs sp
            JOIN war_members ma ON ma.war_id=s.war_id AND ma.fid=sp.faction_a AND ma.seat IS sp.seat_a
            JOIN war_members mb ON mb.war_id=s.war_id AND mb.fid=sp.faction_b AND mb.seat IS sp.seat_b
            WHERE sp.schedule_rowid=s.rowid),
            CASE WHEN p.sender_is_a THEN j.rep_a ELSE j.rep_b END AS rep1,
            CASE WHEN p.sender_is_a THEN j.rep_b ELSE j.rep_a END AS rep2
         FROM ceasefire_schedules s JOIN signed_schedule_pairs p ON p.schedule_rowid=s.rowid
         JOIN joint_fronts j ON j.war_id=s.war_id AND j.faction_a=p.faction_a AND j.faction_b=p.faction_b
         JOIN war_members a ON a.war_id=j.war_id AND a.fid=j.faction_a AND a.seat IS p.seat_a
         JOIN war_members b ON b.war_id=j.war_id AND b.fid=j.faction_b AND b.seat IS p.seat_b
         GROUP BY s.rowid,rep1,rep2",
    ] {
        sqlx::query(sql).execute(&mut *conn).await?;
    }
    Ok(())
}

pub(super) async fn migrate_schema_v39(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    // 列の置換前に旧割合ユーザーだけを更新し、移行前の下書きとの競合を検出する。
    sqlx::query(
        "WITH changed AS MATERIALIZED (
            SELECT id, COALESCE(json_extract(auto_paint_versions, '$.version'), 0) + 1 AS next_version
            FROM users WHERE auto_paint_ap_mode != 'reserve'
         )
         UPDATE users SET auto_paint_versions = json_set(auto_paint_versions,
             '$.version', next_version, '$.ap_mode', next_version, '$.reserve_ap', next_version)
         FROM changed WHERE users.id = changed.id",
    ).execute(&mut *conn).await?;

    // SQLite では既存列の DEFAULT を直接変更できない。旧温存額だけを新しい列に引き継ぐ。
    let old_defaults: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('users')
         WHERE name = 'auto_paint_reserve_ap' AND dflt_value = '50')",
    ).fetch_one(&mut *conn).await?;
    if old_defaults {
        for sql in [
            "ALTER TABLE users RENAME COLUMN auto_paint_reserve_ap TO previous_reserve_ap",
            "ALTER TABLE users ADD COLUMN auto_paint_reserve_ap INTEGER NOT NULL DEFAULT 100",
            "UPDATE users SET auto_paint_reserve_ap = previous_reserve_ap WHERE auto_paint_ap_mode = 'reserve'",
            "ALTER TABLE users DROP COLUMN previous_reserve_ap",
            "ALTER TABLE users DROP COLUMN auto_paint_ap_mode",
            "ALTER TABLE users ADD COLUMN auto_paint_ap_mode TEXT NOT NULL DEFAULT 'reserve'",
        ] {
            sqlx::query(sql).execute(&mut *conn).await?;
        }
    } else {
        sqlx::query("UPDATE users SET auto_paint_ap_mode = 'reserve', auto_paint_reserve_ap = 100 WHERE auto_paint_ap_mode != 'reserve'")
            .execute(conn).await?;
    }
    Ok(())
}

pub(super) async fn migrate_schema_v41(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('war_members') WHERE name='defense_suzerain_seat')",
    ).fetch_one(&mut *conn).await?;
    if !exists {
        sqlx::query("ALTER TABLE war_members ADD COLUMN defense_suzerain_seat INTEGER")
            .execute(&mut *conn).await?;
    }
    sqlx::query("DROP VIEW IF EXISTS war_roster")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "CREATE VIEW war_roster AS SELECT p.*,m.alliance_id,f.id IS NOT NULL alive,
          CASE
            WHEN f.is_extinct=1 THEN NULL
            WHEN p.seat IS NULL THEN p.fid
            WHEN m.alliance_id IS NOT NULL THEN
              (SELECT faction_id FROM live_alliance_members WHERE alliance_id=m.alliance_id ORDER BY designated DESC,id LIMIT 1)
            WHEN p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id) THEN p.fid
            ELSE NULL
          END representative,
          (p.protectorate_id IS NOT NULL AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.protectorate_id)) protectorate_active,
          CASE WHEN p.defense_suzerain_seat IS NOT NULL THEN EXISTS(
              SELECT 1 FROM protectorates pr JOIN live_alliance_members src
                ON src.id=p.defense_suzerain_seat AND src.faction_id=pr.suzerain_faction_id
               AND src.alliance_id=m.alliance_id AND src.season_id=c.season_id
              JOIN war_members suz ON suz.war_id=p.war_id AND suz.fid=src.faction_id
               AND suz.seat=src.id AND suz.protectorate_id=pr.id AND suz.joined
              WHERE pr.id=p.defense_protectorate_id AND pr.season_id=c.season_id
               AND pr.suzerain_faction_id=p.defense_suzerain_fid AND pr.protectorate_faction_id=c.target)
          ELSE (p.defense_protectorate_id IS NULL
            OR EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=p.defense_protectorate_id AND pr.suzerain_faction_id=p.defense_suzerain_fid)
            OR EXISTS(SELECT 1 FROM diplomacy_wars dw WHERE dw.season_id=c.season_id AND dw.war_id=p.war_id
                      AND (dw.faction_a=p.defense_suzerain_fid OR dw.faction_b=p.defense_suzerain_fid))
            OR EXISTS(SELECT 1 FROM war_wait ww WHERE ww.war_id=p.war_id AND ww.defender=p.defense_suzerain_fid)
          ) END defense_invite_active
          FROM war_members p JOIN campaigns c ON c.id=p.war_id
          LEFT JOIN alliance_members m ON p.seat=m.id
          LEFT JOIN factions f ON f.season_id=c.season_id AND f.id=p.fid",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

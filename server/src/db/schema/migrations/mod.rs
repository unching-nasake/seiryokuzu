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
        "CREATE TEMP TABLE saved_offers AS SELECT * FROM war_offers",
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

// 停戦予約(ceasefire_schedules)単位で署名時の両陣営を固定し、同一署名者の別陣営署名が過去予約を上書きしないようにする。
pub(super) async fn migrate_schema_v34(conn: &mut sqlx::SqliteConnection) -> Result<(), sqlx::Error> {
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

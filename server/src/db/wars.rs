use serde_json::Value;
use sqlx::SqliteConnection;

pub async fn declare(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
    now: &str,
) -> Result<i64, sqlx::Error> {
    let war=sqlx::query("INSERT INTO campaigns(season_id,origin,target,started_at,attack_name,defense_name)
        SELECT ?,?,?,?,
          (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2)),
          (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?3))")
        .bind(season).bind(attacker).bind(defender).bind(now).execute(&mut *db).await?.last_insert_rowid();
    for (fid, attack) in [(attacker, true), (defender, false)] {
        sqlx::query("INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
            SELECT ?,f.id,f.name,m.id,?,f.id=? OR NOT ?2 FROM factions f LEFT JOIN alliance_members m
             ON m.season_id=f.season_id AND m.faction_id=f.id
            WHERE f.season_id=?4 AND (f.id=?3 OR m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE season_id=?4 AND faction_id=?3))")
            .bind(war).bind(attack).bind(fid).bind(season).execute(&mut *db).await?;
    }
    join(db, war, attacker, now).await?;
    Ok(war)
}

pub async fn join_invited(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    now: &str,
) -> Result<bool, sqlx::Error> {
    // 宣戦国の脱退後も、開戦時から在籍する勢力には未使用の参戦権が残る。
    let eligible = has_invitation(&mut *db, season, fid, Some(war), None).await?;
    Ok(eligible && join(db, war, fid, now).await? > 0)
}

// 参戦操作と盤面の宣戦判定で同じ資格条件を使う。
pub async fn has_invitation<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
    fid: i64,
    war: Option<i64>,
    target: Option<i64>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM war_roster a JOIN campaigns c ON c.id=a.war_id
         WHERE (?1 IS NULL OR a.war_id=?1) AND a.fid=?2 AND c.season_id=?3
           AND a.attacking AND NOT a.joined AND a.alliance_id IS NOT NULL
           AND EXISTS(SELECT 1 FROM war_roster d WHERE d.war_id=a.war_id AND NOT d.attacking
             AND d.alive AND d.representative IS NOT NULL AND (?4 IS NULL OR d.fid=?4))
           AND NOT EXISTS(
             SELECT 1 FROM war_roster d JOIN alliance_members m ON m.faction_id=d.fid
             WHERE d.war_id=a.war_id AND NOT d.attacking AND d.representative IS NOT NULL
               AND m.alliance_id=a.alliance_id))",
    )
    .bind(war).bind(fid).bind(season).bind(target).fetch_one(db).await
}

async fn join(
    db: &mut SqliteConnection,
    war: i64,
    attacker: i64,
    now: &str,
) -> Result<u64, sqlx::Error> {
    // 同じペアの既存戦争・攻守・戦績を維持し、不可侵中は満了時まで待機する。
    let n=sqlx::query("INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id)
       SELECT c.season_id,min(?2,d.fid),max(?2,d.fid),?2,?3,d.war_id FROM war_roster d JOIN campaigns c ON c.id=d.war_id
       WHERE d.war_id=?1 AND d.attacking=0 AND d.alive AND d.representative IS NOT NULL AND NOT EXISTS
       (SELECT 1 FROM diplomacy_truces t WHERE t.season_id=c.season_id AND t.faction_a=min(?2,d.fid) AND t.faction_b=max(?2,d.fid))
       ON CONFLICT(season_id,faction_a,faction_b) DO NOTHING")
       .bind(war).bind(attacker).bind(now).execute(&mut *db).await?.rows_affected();
    if n > 0 {
        sqlx::query("INSERT OR IGNORE INTO war_wait(war_id,attacker,defender)
          SELECT d.war_id,?2,d.fid FROM war_roster d JOIN campaigns c ON c.id=d.war_id
          JOIN diplomacy_truces t ON t.season_id=c.season_id AND t.faction_a=min(?2,d.fid) AND t.faction_b=max(?2,d.fid)
          WHERE d.war_id=?1 AND d.attacking=0 AND d.alive AND d.alliance_id IS NOT NULL")
          .bind(war).bind(attacker).execute(&mut *db).await?;
        sqlx::query("UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?")
            .bind(war)
            .bind(attacker)
            .execute(&mut *db)
            .await?;
        sqlx::query("UPDATE factions SET protection_remaining_ticks=0 WHERE protection_remaining_ticks>0 AND id IN
             (SELECT faction_a FROM diplomacy_wars WHERE war_id=?1 UNION SELECT faction_b FROM diplomacy_wars WHERE war_id=?1)")
            .bind(war).execute(&mut *db).await?;
        sqlx::query("DELETE FROM war_offers WHERE war_id=?")
            .bind(war)
            .execute(&mut *db)
            .await?;
    }
    Ok(n)
}

pub async fn resume(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
) -> Result<bool, sqlx::Error> {
    let (a, b) = (a.min(b), a.max(b));
    let pending = sqlx::query_as::<_, (i64, i64)>(
        "DELETE FROM war_wait WHERE (attacker,defender) IN ((?1,?2),(?2,?1))
      AND war_id IN (SELECT id FROM campaigns WHERE season_id=?3) RETURNING war_id,attacker",
    )
    .bind(a)
    .bind(b)
    .bind(season)
    .fetch_all(&mut *db)
    .await?;
    for (war, attacker) in pending {
        let n=sqlx::query("INSERT OR IGNORE INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id)
            SELECT ?,?,?,?,?,? WHERE EXISTS(SELECT 1 FROM war_roster d JOIN war_roster x ON x.war_id=d.war_id
            WHERE d.war_id=?6 AND d.fid IN (?2,?3) AND d.attacking=0 AND d.alive AND d.alliance_id IS NOT NULL
              AND x.fid=?4 AND x.alive AND x.joined
              AND NOT EXISTS(SELECT 1 FROM alliance_members WHERE alliance_id=d.alliance_id AND faction_id=x.fid)
              AND EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=?6 AND attacker_faction_id=x.fid))")
          .bind(season).bind(a).bind(b).bind(attacker).bind(super::now_rfc3339()).bind(war).execute(&mut *db).await?.rows_affected();
        if n > 0 {
            sqlx::query("UPDATE factions SET protection_remaining_ticks=0 WHERE season_id=? AND id IN (?,?)")
              .bind(season).bind(a).bind(b).execute(&mut *db).await?;
            // 再開ペアが実際に現同盟同士の一括停戦対象と代表を変える場合だけ該当提案を失効させる
            sqlx::query(
                "DELETE FROM war_offers
                 WHERE war_id=?1
                   AND EXISTS (
                     SELECT 1 FROM war_joint
                     WHERE war_id=?1
                       AND faction_a=?2
                       AND faction_b=?3
                       AND ((rep_a=war_offers.sender AND rep_b=war_offers.recipient)
                         OR (rep_a=war_offers.recipient AND rep_b=war_offers.sender))
                   )",
            )
            .bind(war)
            .bind(a)
            .bind(b)
            .execute(&mut *db)
            .await?;
            return Ok(true);
        }
    }
    Ok(false)
}

pub async fn list<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows=sqlx::query_scalar::<_,String>("SELECT json_object(
        'id',c.id,'attacker',c.origin,'defender',c.target,'started_at',c.started_at,
        'attack_name',c.attack_name,'defense_name',c.defense_name,
        'members',(SELECT json_group_array(json_object('id',fid,'name',name,'alliance_id',alliance_id,
          'attacking',attacking,'leader',representative,'joined',joined,'alive',alive,'captured',captured,'lost',lost))
          FROM war_roster WHERE war_id=c.id),
        'waiting',(SELECT json_group_array(json_array(attacker,defender)) FROM war_wait WHERE war_id=c.id),
        'effective_in',(SELECT effective_tick-ticks FROM ceasefire_schedules CROSS JOIN membership_clock
          WHERE war_id=c.id AND EXISTS(SELECT 1 FROM war_joint WHERE war_id=c.id)),
        'offers',(SELECT json_group_array(json_object('id',war_offers.id,'from',sender,'to',recipient,
          'expires_in',expires_tick-ticks,'effective_in',effective_tick-ticks)) FROM war_offers CROSS JOIN membership_clock WHERE war_id=c.id))
        FROM campaigns c WHERE c.season_id=? AND (attack_name IS NOT NULL OR defense_name IS NOT NULL) ORDER BY c.id DESC")
        .bind(season).fetch_all(exec).await?;
    rows.into_iter()
        .map(|s| serde_json::from_str(&s).map_err(|e| sqlx::Error::Decode(Box::new(e))))
        .collect()
}

pub(crate) async fn load_pairs(
    pool: &sqlx::SqlitePool, season: i64,
) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    sqlx::query_as("SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?")
        .bind(season).fetch_all(pool).await
}

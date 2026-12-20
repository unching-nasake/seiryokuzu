use serde_json::Value;
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct DeclarationRecipients {
    // 当事国、攻撃側の同盟国、防衛側の同盟国の順。
    pub users: [Vec<i64>; 3],
    pub attacker_allies: BTreeSet<i64>,
    pub defender_allies: BTreeSet<i64>,
}

/// 開戦時の名簿から保存通知・プッシュの宛先と、公開イベント用の勢力IDだけを同時に取得する。
pub(crate) async fn declaration_recipients(
    db: &mut SqliteConnection,
    war: i64,
    actor_uid: i64,
    attacker: i64,
    defender: i64,
) -> Result<DeclarationRecipients, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Option<i64>, i64, bool)>(
        "SELECT f.user_id, m.fid, m.attacking FROM war_members m
         LEFT JOIN faction_members f ON f.faction_id=m.fid AND f.user_id!=?2
         WHERE m.war_id=?1",
    )
    .bind(war)
    .bind(actor_uid)
    .fetch_all(db)
    .await?;
    let mut recipients = DeclarationRecipients::default();
    for (user, fid, attacking) in rows {
        let group = if fid == attacker || fid == defender {
            0
        } else if attacking {
            recipients.attacker_allies.insert(fid);
            1
        } else {
            recipients.defender_allies.insert(fid);
            2
        };
        if let Some(user) = user {
            recipients.users[group].push(user);
        }
    }
    Ok(recipients)
}

/// 即時交戦先・不可侵満了待ちの勢力ID集合を昇順・重複排除して決定論的 64-bit 版へ変換する。
/// クライアント (`client/src/shared/diplomacy.ts::computeWarScopeVersion`) と同一の FNV-1a 64-bit 手順。
pub fn compute_war_scope_version(immediate: &[i64], waiting: &[i64]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let normalize = |ids: &[i64]| -> Vec<i64> {
        let mut v: Vec<i64> = ids.iter().copied().filter(|&id| id > 0).collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let imm = normalize(immediate);
    let wait = normalize(waiting);
    let mut hash = FNV_OFFSET;
    for id in imm {
        hash ^= id as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^= 0xffff_ffff_u64;
    hash = hash.wrapping_mul(FNV_PRIME);
    for id in wait {
        hash ^= id as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// 開戦 (`declare`) 実行時に実際に新規登録される即時交戦先と不可侵満了待ちの勢力ID集合を返す。
pub async fn preview_declare_opponents(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
) -> Result<(Vec<i64>, Vec<i64>), sqlx::Error> {
    let rows: Vec<(i64, bool, bool)> = sqlx::query_as(
        "SELECT f.id,
                m.alliance_id IS NOT NULL,
                EXISTS(SELECT 1 FROM diplomacy_truces t
                       WHERE t.season_id=?1 AND t.faction_a=min(?2,f.id) AND t.faction_b=max(?2,f.id)
                         AND t.remaining_ticks>0)
         FROM factions f
         LEFT JOIN alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
         WHERE f.season_id=?1
           AND (f.id=?3 OR m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?3))
           AND NOT EXISTS(SELECT 1 FROM diplomacy_wars w
                          WHERE w.season_id=?1 AND w.faction_a=min(?2,f.id) AND w.faction_b=max(?2,f.id))
         ORDER BY f.id",
    )
    .bind(season)
    .bind(attacker)
    .bind(defender)
    .fetch_all(db)
    .await?;
    let mut immediate = Vec::new();
    let mut waiting = Vec::new();
    for (fid, has_alliance, in_truce) in rows {
        if in_truce {
            if has_alliance {
                waiting.push(fid);
            }
        } else {
            immediate.push(fid);
        }
    }
    Ok((immediate, waiting))
}

/// 途中参戦 (`join_invited`) 実行時に実際に新規登録される即時交戦先と不可侵満了待ちの勢力ID集合を返す。
pub async fn preview_join_opponents(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    attacker: i64,
) -> Result<(Vec<i64>, Vec<i64>), sqlx::Error> {
    let immediate: Vec<i64> = sqlx::query_scalar(
        "SELECT d.fid
         FROM war_roster d
         JOIN campaigns c ON c.id=d.war_id
         WHERE d.war_id=?1 AND c.season_id=?2
           AND d.attacking=0 AND d.alive AND d.representative IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM diplomacy_truces t
                          WHERE t.season_id=?2 AND t.faction_a=min(?3,d.fid) AND t.faction_b=max(?3,d.fid)
                            AND t.remaining_ticks>0)
           AND NOT EXISTS(SELECT 1 FROM diplomacy_wars w
                          WHERE w.season_id=?2 AND w.faction_a=min(?3,d.fid) AND w.faction_b=max(?3,d.fid))
         ORDER BY d.fid",
    )
    .bind(war)
    .bind(season)
    .bind(attacker)
    .fetch_all(&mut *db)
    .await?;
    let waiting: Vec<i64> = sqlx::query_scalar(
        "SELECT d.fid
         FROM war_roster d
         JOIN campaigns c ON c.id=d.war_id
         JOIN diplomacy_truces t ON t.season_id=?2 AND t.faction_a=min(?3,d.fid) AND t.faction_b=max(?3,d.fid)
           AND t.remaining_ticks>0
         WHERE d.war_id=?1 AND c.season_id=?2
           AND d.attacking=0 AND d.alive AND d.alliance_id IS NOT NULL
         ORDER BY d.fid",
    )
    .bind(war)
    .bind(season)
    .bind(attacker)
    .fetch_all(&mut *db)
    .await?;
    Ok((immediate, waiting))
}

pub async fn declare(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
    now: &str,
) -> Result<i64, sqlx::Error> {
    let tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut *db, season).await;
    declare_at_tick(db, season, attacker, defender, now, tick).await
}

pub async fn declare_at_tick(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
    now: &str,
    tick: i64,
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
    let (attack_name, defense_name): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT attack_name, defense_name FROM campaigns WHERE id = ?",
    )
    .bind(war)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or((None, None));
    // 不可侵待機・滅亡を除き、開戦時点で実際に即時交戦へ入った防衛同盟員だけを auto_defenders とする
    let auto_defenders: Vec<i64> = sqlx::query_scalar(
        "SELECT CASE WHEN faction_a = ?3 THEN faction_b ELSE faction_a END
         FROM diplomacy_wars
         WHERE season_id = ?1 AND war_id = ?2 AND (faction_a = ?3 OR faction_b = ?3)
           AND CASE WHEN faction_a = ?3 THEN faction_b ELSE faction_a END != ?4
         ORDER BY 1 ASC",
    )
    .bind(season)
    .bind(war)
    .bind(attacker)
    .bind(defender)
    .fetch_all(&mut *db)
    .await?;
    let payload = serde_json::json!({
        "attacker": attacker,
        "defender": defender,
        "war_id": war,
        "attack_alliance": attack_name,
        "defense_alliance": defense_name,
        "auto_defenders": auto_defenders,
    });
    super::timelapse_diplomacy::record_timelapse_event_in_tx(
        &mut *db,
        season,
        tick,
        "war_declared",
        Some(attacker),
        Some(defender),
        &payload,
        now,
    )
    .await?;
    Ok(war)
}

pub async fn join_invited(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    now: &str,
) -> Result<bool, sqlx::Error> {
    let tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut *db, season).await;
    join_invited_at_tick(db, season, war, fid, now, tick).await
}

pub async fn join_invited_at_tick(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    now: &str,
    tick: i64,
) -> Result<bool, sqlx::Error> {
    // 宣戦国の脱退後も、開戦時から在籍する勢力には未使用の参戦権が残る。
    let eligible = has_invitation(&mut *db, season, fid, Some(war), None).await?;
    if !eligible {
        return Ok(false);
    }
    let joined_count = join(db, war, fid, now).await?;
    if joined_count > 0 {
        let targets: Vec<i64> = sqlx::query_scalar(
            "SELECT CASE WHEN faction_a = ?2 THEN faction_b ELSE faction_a END
             FROM diplomacy_wars WHERE season_id = ?1 AND war_id = ?3 AND (faction_a = ?2 OR faction_b = ?2)
             ORDER BY 1 ASC",
        )
        .bind(season)
        .bind(fid)
        .bind(war)
        .fetch_all(&mut *db)
        .await?;
        let payload = serde_json::json!({
            "faction_id": fid,
            "war_id": war,
            "reason": "invited",
            "targets": targets,
        });
        super::timelapse_diplomacy::record_timelapse_event_in_tx(
            &mut *db,
            season,
            tick,
            "war_joined",
            Some(fid),
            targets.first().copied(),
            &payload,
            now,
        )
        .await?;
        return Ok(true);
    }
    Ok(false)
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
    let tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut *db, season).await;
    resume_at_tick(db, season, a, b, tick).await
}

pub async fn resume_at_tick(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
    tick: i64,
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
            let now = super::now_rfc3339();
            let target = if attacker == a { b } else { a };
            let payload = serde_json::json!({
                "faction_id": attacker,
                "war_id": war,
                "reason": "truce_expired",
                "targets": [target],
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *db,
                season,
                tick,
                "war_joined",
                Some(attacker),
                Some(target),
                &payload,
                &now,
            )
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
        'members',(SELECT json_group_array(json_object('id',fid,'name',name,
          'current_name',COALESCE((SELECT f.name FROM factions f WHERE f.season_id=c.season_id AND f.id=war_roster.fid),name),
          'alliance_id',alliance_id,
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

/// 起動復旧等で解散待ち (`is_extinct != 0`) が確定した勢力ID集合を取得する。
pub(crate) async fn load_extinct_faction_ids<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
) -> Result<std::collections::HashSet<u16>, sqlx::Error> {
    let rows: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM factions WHERE season_id = ? AND is_extinct != 0")
            .bind(season)
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|id| u16::try_from(id).ok().filter(|&v| v != 0))
        .collect())
}

/// 指定勢力の有効な交戦相手（両当事国とも解散待ちでないもの）を取得する。
pub(crate) async fn load_active_enemy_fids<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
    fid: u16,
) -> Result<std::collections::HashSet<u16>, sqlx::Error> {
    if fid == 0 {
        return Ok(std::collections::HashSet::new());
    }
    let fid_i64 = i64::from(fid);
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT w.faction_a, w.faction_b
         FROM diplomacy_wars w
         WHERE w.season_id = ? AND (w.faction_a = ? OR w.faction_b = ?)
           AND NOT EXISTS (
               SELECT 1 FROM factions f
               WHERE f.season_id = w.season_id
                 AND (f.id = w.faction_a OR f.id = w.faction_b)
                 AND f.is_extinct != 0
           )",
    )
    .bind(season)
    .bind(fid_i64)
    .bind(fid_i64)
    .fetch_all(db)
    .await?;
    let mut enemies = std::collections::HashSet::with_capacity(rows.len());
    for (fa, fb) in rows {
        let other = if fa == fid_i64 { fb } else { fa };
        if let Ok(ef) = u16::try_from(other) {
            if ef != 0 {
                enemies.insert(ef);
            }
        }
    }
    Ok(enemies)
}

/// 複数の対象勢力について、有効な交戦相手マップ（解散待ち勢力を除外）を取得する。
pub(crate) async fn load_active_enemies_by_owners<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
    owners: &[u16],
) -> Result<std::collections::HashMap<u16, std::collections::HashSet<u16>>, sqlx::Error> {
    let mut result: std::collections::HashMap<u16, std::collections::HashSet<u16>> =
        owners.iter().copied().filter(|&o| o != 0).map(|o| (o, std::collections::HashSet::new())).collect();
    if result.is_empty() {
        return Ok(result);
    }
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT w.faction_a, w.faction_b
         FROM diplomacy_wars w
         WHERE w.season_id = ?
           AND NOT EXISTS (
               SELECT 1 FROM factions f
               WHERE f.season_id = w.season_id
                 AND (f.id = w.faction_a OR f.id = w.faction_b)
                 AND f.is_extinct != 0
           )",
    )
    .bind(season)
    .fetch_all(db)
    .await?;
    for (fa, fb) in rows {
        if let (Ok(ua), Ok(ub)) = (u16::try_from(fa), u16::try_from(fb)) {
            if ua == 0 || ub == 0 || ua == ub {
                continue;
            }
            if let Some(set) = result.get_mut(&ua) {
                set.insert(ub);
            }
            if let Some(set) = result.get_mut(&ub) {
                set.insert(ua);
            }
        }
    }
    Ok(result)
}

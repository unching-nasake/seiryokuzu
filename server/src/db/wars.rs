use serde_json::Value;
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

/// 個別戦線の最新の戦争名。画面の campaignTitle と同じく開戦時の勢力名を使う。
pub(crate) async fn campaign_title(
    db: &mut SqliteConnection,
    war: i64,
) -> Result<String, sqlx::Error> {
    // 開戦時に統合された戦線だけは負の親IDの履歴を使う。所属だけでは同盟戦にしない。
    let row: Option<(Option<String>, Option<String>, i64, bool, Option<i64>, bool)> = sqlx::query_as(
        "SELECT coalesce(CASE WHEN h.attack_key<0 THEN
                    CASE WHEN h.war_id<0 THEN g.attack_name ELSE c.attack_name END END,
                    pa.name,(SELECT value->>'name' FROM json_each(pg.archived,'$.members')
                             WHERE value->>'id'=pg.archived->>'attacker'),a.name),
                coalesce(CASE WHEN h.defense_key<0 THEN
                    CASE WHEN h.war_id<0 THEN g.defense_name ELSE c.defense_name END END,
                    pd.name,(SELECT value->>'name' FROM json_each(pg.archived,'$.members')
                             WHERE value->>'id'=pg.archived->>'defender'),d.name),
                coalesce(h.round,0), coalesce(h.attack_key<0 OR h.defense_key<0,0),
                g.parent, coalesce(h.war_id=c.id,0)
         FROM campaigns c
         LEFT JOIN campaign_groups g ON g.war_id=c.id
         LEFT JOIN campaign_history h ON h.id=coalesce(
             (SELECT id FROM campaign_history WHERE war_id=c.id ORDER BY id DESC LIMIT 1),
             (SELECT id FROM campaign_history WHERE war_id=-g.parent ORDER BY id DESC LIMIT 1))
         LEFT JOIN campaign_groups pg ON pg.war_id=-h.war_id
         LEFT JOIN campaigns pc ON pc.id=pg.war_id
         LEFT JOIN war_members pa ON pa.war_id=pc.id AND pa.fid=pc.origin
         LEFT JOIN war_members pd ON pd.war_id=pc.id AND pd.fid=pc.target
         LEFT JOIN war_members a ON a.war_id=c.id AND a.fid=c.origin
         LEFT JOIN war_members d ON d.war_id=c.id AND d.fid=c.target
         WHERE c.id=?",
    )
    .bind(war)
    .fetch_optional(db)
    .await?;
    let Some((Some(left), Some(right), round, alliance, parent, own)) = row else {
        return Ok(format!("戦争#{war}"));
    };
    let prefix = if round > 1 {
        format!("第{round}次")
    } else {
        String::new()
    };
    let separator = if alliance { "対" } else { "・" };
    if let Some(id) = parent.filter(|_| round == 0) {
        return Ok(format!("統合戦争#{id}（戦線#{war}）"));
    }
    let title = format!("{prefix}{left}{separator}{right}戦争");
    if parent.is_some() && !own {
        Ok(format!("{title}（戦線#{war}）"))
    } else {
        Ok(title)
    }
}

#[derive(Default)]
pub(crate) struct DeclarationRecipients {
    // 0:当事国, 1:攻撃側同盟国(任意参戦), 2:防衛側同盟国(自動参戦),
    // 3:防衛側宗主国(自動参戦), 4:防衛側宗主国の同盟国(防衛任意参戦)
    // 5: 名簿に残るが即時参戦できない同盟国
    pub users: [Vec<i64>; 6],
    pub unavailable_allies: BTreeSet<i64>,
    pub attacker_allies: BTreeSet<i64>,
    pub defender_allies: BTreeSet<i64>,
    pub defender_suzerain: Option<i64>,
    pub defender_suzerain_name: Option<String>,
    pub defender_suzerain_allies: BTreeSet<i64>,
}

/// 開戦時の名簿から保存通知・プッシュの宛先と、公開イベント用の勢力IDだけを同時に取得する。
pub(crate) async fn declaration_recipients(
    db: &mut SqliteConnection,
    war: i64,
    actor_uid: i64,
    attacker: i64,
    defender: i64,
) -> Result<DeclarationRecipients, sqlx::Error> {
    let rows = sqlx::query_as::<_, (Option<i64>, i64, bool, bool, Option<i64>, String)>(
        "SELECT f.user_id, m.fid, m.attacking, m.joined, m.protectorate_id, m.name
         FROM war_members m
         LEFT JOIN faction_members f ON f.faction_id=m.fid AND f.user_id!=?2
         WHERE m.war_id=?1",
    )
    .bind(war)
    .bind(actor_uid)
    .fetch_all(db)
    .await?;
    let mut recipients = DeclarationRecipients::default();
    for (user, fid, attacking, joined, protectorate_id, name) in rows {
        let group = if fid == attacker || fid == defender {
            0
        } else if attacking {
            recipients.attacker_allies.insert(fid);
            1
        } else if protectorate_id.is_some() {
            recipients.defender_suzerain = Some(fid);
            recipients.defender_suzerain_name = Some(name);
            3
        } else if !joined {
            recipients.defender_suzerain_allies.insert(fid);
            4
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

/// 直接の保護関係および「同盟国の保護国⇔宗主国の同盟国」の間接不可侵を判定する SQL 条件式を返す。
// SQL に展開する式は固定の列名・プレースホルダーだけに限定する。
pub(crate) fn prot_non_aggression_exists_sql(season_expr: &'static str, a_expr: &'static str, b_expr: &'static str) -> String {
    format!(
        "(EXISTS(SELECT 1 FROM protectorates dp
                 WHERE dp.season_id={season_expr}
                   AND ((dp.suzerain_faction_id={a_expr} AND dp.protectorate_faction_id={b_expr})
                     OR (dp.suzerain_faction_id={b_expr} AND dp.protectorate_faction_id={a_expr})))
          OR EXISTS(SELECT 1 FROM protectorates dp
                    JOIN factions ds ON ds.season_id=dp.season_id AND ds.id=dp.suzerain_faction_id AND ds.is_extinct=0
                    JOIN alliance_members dm1 ON dm1.season_id=dp.season_id AND dm1.faction_id=dp.suzerain_faction_id
                    JOIN alliance_members dm2 ON dm2.season_id=dp.season_id AND dm2.alliance_id=dm1.alliance_id
                    WHERE dp.season_id={season_expr}
                      AND ((dp.protectorate_faction_id={a_expr} AND dm2.faction_id={b_expr})
                        OR (dp.protectorate_faction_id={b_expr} AND dm2.faction_id={a_expr}))))"
    )
}

async fn has_protectorate_non_aggression(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
) -> Result<bool, sqlx::Error> {
    let sql = format!("SELECT {}", prot_non_aggression_exists_sql("?1", "?2", "?3"));
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(season)
        .bind(a)
        .bind(b)
        .fetch_one(db)
        .await
}

/// 開戦 (`declare`) 実行時に実際に新規登録される即時交戦先と不可侵満了待ちの勢力ID集合を返す。
pub async fn preview_declare_opponents(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
) -> Result<(Vec<i64>, Vec<i64>), sqlx::Error> {
    let sql = format!(
        "SELECT f.id,
                (m.alliance_id IS NOT NULL OR p.id IS NOT NULL),
                EXISTS(SELECT 1 FROM diplomacy_truces t
                       WHERE t.season_id=?1 AND t.faction_a=min(?2,f.id) AND t.faction_b=max(?2,f.id)
                         AND t.remaining_ticks>0)
         FROM factions f
         LEFT JOIN alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
         LEFT JOIN protectorates p ON p.season_id=f.season_id AND p.protectorate_faction_id=?3 AND p.suzerain_faction_id=f.id
         WHERE f.season_id=?1
           AND f.is_extinct=0
           AND (f.id=?3
                OR m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?3)
                OR p.id IS NOT NULL)
           AND NOT EXISTS(SELECT 1 FROM diplomacy_wars w
                          WHERE w.season_id=?1 AND w.faction_a=min(?2,f.id) AND w.faction_b=max(?2,f.id))
           AND NOT {}
         ORDER BY f.id",
        prot_non_aggression_exists_sql("?1", "?2", "f.id")
    );
    let rows: Vec<(i64, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(season)
        .bind(attacker)
        .bind(defender)
        .fetch_all(db)
        .await?;
    let mut immediate = Vec::new();
    let mut waiting = Vec::new();
    for (fid, auto_defender, in_truce) in rows {
        if in_truce {
            if auto_defender {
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
    joiner: i64,
) -> Result<(Vec<i64>, Vec<i64>), sqlx::Error> {
    let non_aggression = prot_non_aggression_exists_sql("?2", "?3", "d.fid");
    let immediate_sql = format!(
        "SELECT d.fid
         FROM war_roster me
         JOIN war_roster d ON d.war_id=me.war_id AND d.attacking!=me.attacking
         JOIN campaigns c ON c.id=d.war_id
         WHERE me.war_id=?1 AND me.fid=?3 AND c.season_id=?2
           AND (me.joined OR me.defense_invite_active)
           AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?3 AND x.opponent=d.fid) AND d.joined=1 AND d.alive AND d.representative IS NOT NULL
           AND (d.protectorate_id IS NULL OR d.protectorate_active)
           AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=?2 AND ef.id=d.fid AND ef.is_extinct=0)
           AND NOT EXISTS(SELECT 1 FROM diplomacy_truces t
                          WHERE t.season_id=?2 AND t.faction_a=min(?3,d.fid) AND t.faction_b=max(?3,d.fid)
                            AND t.remaining_ticks>0)
           AND NOT EXISTS(SELECT 1 FROM diplomacy_wars w
                          WHERE w.season_id=?2 AND w.faction_a=min(?3,d.fid) AND w.faction_b=max(?3,d.fid))
           AND NOT {non_aggression}
         ORDER BY d.fid"
    );
    let immediate: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(immediate_sql))
        .bind(war)
        .bind(season)
        .bind(joiner)
        .fetch_all(&mut *db)
        .await?;
    let waiting_sql = format!(
        "SELECT d.fid
         FROM war_roster me
         JOIN war_roster d ON d.war_id=me.war_id AND d.attacking!=me.attacking
         JOIN campaigns c ON c.id=d.war_id
         JOIN diplomacy_truces t ON t.season_id=?2 AND t.faction_a=min(?3,d.fid) AND t.faction_b=max(?3,d.fid)
           AND t.remaining_ticks>0
         WHERE me.war_id=?1 AND me.fid=?3 AND c.season_id=?2
           AND (me.joined OR me.defense_invite_active)
           AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?3 AND x.opponent=d.fid) AND d.joined=1 AND d.alive
           AND ((d.protectorate_id IS NULL AND d.alliance_id IS NOT NULL) OR d.protectorate_active)
           AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=?2 AND ef.id=d.fid AND ef.is_extinct=0)
           AND NOT {non_aggression}
         ORDER BY d.fid"
    );
    let waiting: Vec<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(waiting_sql))
        .bind(war)
        .bind(season)
        .bind(joiner)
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
    Ok(declare_with_protection_changes(db, season, attacker, defender, now, tick).await?.0)
}

pub async fn declare_with_protection_changes(
    db: &mut SqliteConnection,
    season: i64,
    attacker: i64,
    defender: i64,
    now: &str,
    tick: i64,
) -> Result<(i64, Vec<i64>), sqlx::Error> {
    let alive_parties: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM factions
         WHERE season_id = ?1 AND id IN (?2, ?3) AND is_extinct = 0",
    )
    .bind(season)
    .bind(attacker)
    .bind(defender)
    .fetch_one(&mut *db)
    .await?;
    if alive_parties != 2 {
        return Err(sqlx::Error::RowNotFound);
    }
    let war=sqlx::query("INSERT INTO campaigns(season_id,origin,target,started_at,attack_name,defense_name)
        SELECT ?1,?2,?3,?4,
          (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2)),
          (SELECT name FROM alliances WHERE id=(SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?3))")
        .bind(season).bind(attacker).bind(defender).bind(now).execute(&mut *db).await?.last_insert_rowid();
    for (fid, attack) in [(attacker, true), (defender, false)] {
        sqlx::query("INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
            SELECT ?,f.id,f.name,m.id,?,f.id=? OR NOT ?2 FROM factions f LEFT JOIN alliance_members m
             ON m.season_id=f.season_id AND m.faction_id=f.id
            WHERE f.season_id=?4 AND f.is_extinct=0 AND (f.id=?3 OR m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE season_id=?4 AND faction_id=?3))")
            .bind(war).bind(attack).bind(fid).bind(season).execute(&mut *db).await?;
    }
    // 防衛側が保護国の場合、宗主国を自動防衛参戦（joined=1, protectorate_id=pr.id）として追加し、
    // 宗主国が同盟加盟中であれば他同盟国を未参戦の防衛側任意参戦候補（joined=0）として登録する。
    // 宗主国自身が既に滅亡確定済み(is_extinct=1)の場合は、その同盟国にも防衛枠・招待・通知を作らない。
    let suzerain_info: Option<(i64, i64)> = sqlx::query_as(
        "SELECT p.id, p.suzerain_faction_id
         FROM protectorates p
         JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
         WHERE p.season_id = ?1 AND p.protectorate_faction_id = ?2",
    )
    .bind(season)
    .bind(defender)
    .fetch_optional(&mut *db)
    .await?;
    if let Some((prot_rel_id, suzerain_fid)) = suzerain_info {
        // 攻撃側と宗主国に直接または間接の保護不可侵がある場合、宗主国（およびその同盟員）は自動防衛参戦・待機しない。
        let blocked_with_attacker =
            has_protectorate_non_aggression(&mut *db, season, attacker, suzerain_fid).await?;
        if !blocked_with_attacker {
            sqlx::query(
                "INSERT OR IGNORE INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id)
                 SELECT ?1, f.id, f.name, m.id, 0, 1, ?2
                 FROM factions f
                 LEFT JOIN alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
                 WHERE f.season_id=?3 AND f.id=?4 AND f.is_extinct=0",
            )
            .bind(war)
            .bind(prot_rel_id)
            .bind(season)
            .bind(suzerain_fid)
            .execute(&mut *db)
            .await?;
            // 宗主国の同盟国（宗主国自身を除く）を防衛側の未参戦メンバー（任意参戦可）として登録
            // 自動防衛用の protectorate_id と混同しないよう、招待元は defense_* 列に記録する
            sqlx::query(
                "INSERT OR IGNORE INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id,defense_protectorate_id,defense_suzerain_fid)
                 SELECT ?1, f.id, f.name, m.id, 0, 0, NULL, ?4, ?3
                 FROM factions f
                 JOIN alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
                 WHERE f.season_id=?2
                   AND f.id != ?3
                   AND f.is_extinct=0
                   AND m.alliance_id = (SELECT alliance_id FROM alliance_members WHERE season_id=?2 AND faction_id=?3)",
            )
            .bind(war)
            .bind(season)
            .bind(suzerain_fid)
            .bind(prot_rel_id)
            .execute(&mut *db)
            .await?;
        }
    }
    let (joined_count, broken) = join(db, war, attacker, now, false).await?;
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
    if joined_count > 0 {
        // 同盟結成後に二つ目の戦線が開かれた場合も同じ親にまとめる。
        // 今回の名簿内に既存の宣戦国・被侵略国が揃う場合だけ統合を調べる。
        let related = sqlx::query_scalar::<_, i64>(
            "SELECT m.alliance_id FROM war_members a
             JOIN war_members d ON d.war_id=a.war_id AND NOT d.attacking
             JOIN alliance_members m ON m.id IN (a.seat,d.seat)
             JOIN war_members prior ON prior.fid=a.fid AND prior.war_id<>a.war_id
             JOIN campaigns c ON c.id=prior.war_id AND c.origin=a.fid AND c.target=d.fid
             WHERE a.war_id=? AND a.attacking AND c.season_id=? LIMIT 1",
        ).bind(war).bind(season).fetch_optional(&mut *db).await?;
        if let Some(id) = related {
            merge_related(db, season, Some(now), Some(id)).await?;
            let grouped: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM campaign_groups WHERE war_id=?)",
            ).bind(war).fetch_one(&mut *db).await?;
            if grouped {
                // 開戦時点で親に含まれるため、独立した再戦として採番しない。
                return Ok((war, broken));
            }
        }
        record_expansion(db, war, Some(now), &[]).await?;
    }
    Ok((war, broken))
}

async fn active_factions(
    db: &mut SqliteConnection,
    war: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT faction_a FROM diplomacy_wars WHERE war_id=?1
         UNION SELECT faction_b FROM diplomacy_wars WHERE war_id=?1
         ORDER BY 1",
    )
    .bind(war)
    .fetch_all(&mut *db)
    .await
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
    Ok(join_invited_with_protection_changes(db, season, war, fid, now, tick).await?.is_some())
}

/// 参戦不能は None、成功時は同じ更新で設立保護が解除された勢力だけを返す。
pub async fn join_invited_with_protection_changes(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    fid: i64,
    now: &str,
    tick: i64,
) -> Result<Option<Vec<i64>>, sqlx::Error> {
    // 宣戦国の脱退後も、有効な加盟席には未使用の参戦権が残る。
    let eligible = has_invitation(&mut *db, season, fid, Some(war), None).await?;
    if !eligible {
        return Ok(None);
    }
    let (joined, broken) = enter_war(db, season, war, fid, now, tick, false).await?;
    if joined {
        alliance::sync_front(db, season, war, fid, now, tick).await?;
        Ok(Some(broken))
    } else {
        Ok(None)
    }
}

async fn enter_war(
    db: &mut SqliteConnection, season: i64, war: i64, fid: i64,
    now: &str, tick: i64, auto_defense: bool,
) -> Result<(bool, Vec<i64>), sqlx::Error> {
    let before = active_factions(db, war).await?;
    let (joined_count, broken) = join(db, war, fid, now, auto_defense).await?;
    if joined_count == 0 {
        return Ok((false, broken));
    }
    let after = active_factions(db, war).await?;
    let entrants: Vec<i64> = after.into_iter().filter(|id| !before.contains(id)).collect();
    if !entrants.is_empty() {
        record_participation(db, war, now, &entrants).await?;
    }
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
        "reason": if auto_defense { "alliance_defense" } else { "invited" },
        "targets": targets,
        "entrants": entrants,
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
    Ok((true, broken))
}

// 参戦操作と盤面の宣戦判定で同じ資格条件を使う（攻撃側同盟国・防衛側宗主国同盟国の双方に対応）。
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
           AND NOT a.joined AND a.alliance_id IS NOT NULL AND a.defense_invite_active
           AND EXISTS(SELECT 1 FROM factions me_f WHERE me_f.season_id=?3 AND me_f.id=?2 AND me_f.is_extinct=0)
           AND EXISTS(SELECT 1 FROM war_roster d WHERE d.war_id=a.war_id AND d.attacking!=a.attacking
             AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?2 AND x.opponent=d.fid) AND d.joined=1 AND d.alive AND d.representative IS NOT NULL
             AND (d.protectorate_id IS NULL OR d.protectorate_active)
             AND (?4 IS NULL OR d.fid=?4))
           AND NOT EXISTS(
             SELECT 1 FROM war_roster d JOIN alliance_members m ON m.faction_id=d.fid AND m.season_id=?3
             WHERE d.war_id=a.war_id AND d.attacking!=a.attacking AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?2 AND x.opponent=d.fid) AND d.joined=1 AND d.representative IS NOT NULL
               AND (d.protectorate_id IS NULL OR d.protectorate_active)
               AND m.alliance_id=a.alliance_id))",
    )
    .bind(war).bind(fid).bind(season).bind(target).fetch_one(db).await
}

async fn join(
    db: &mut SqliteConnection,
    war: i64,
    joiner: i64,
    now: &str,
    auto_defense: bool,
) -> Result<(u64, Vec<i64>), sqlx::Error> {
    let joiner_attacking: bool = sqlx::query_scalar(
        "SELECT attacking FROM war_members WHERE war_id=?1 AND fid=?2",
    )
    .bind(war)
    .bind(joiner)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or(true);
    // 同じペアの既存戦争・攻守・戦績を維持し、不可侵中は満了時まで待機する。
    // 防衛側からの任意参戦時も diplomacy_wars.attacker_faction_id には攻撃側勢力IDを設定する。
    let non_aggression = prot_non_aggression_exists_sql("c.season_id", "?2", "d.fid");
    let insert_war_sql = format!(
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id)
         SELECT c.season_id, min(?2,d.fid), max(?2,d.fid),
                CASE WHEN ?4 THEN ?2 ELSE d.fid END,
                ?3, d.war_id
         FROM war_roster d
         JOIN campaigns c ON c.id=d.war_id
         WHERE d.war_id=?1 AND d.attacking!=?4 AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?2 AND x.opponent=d.fid) AND d.joined=1 AND d.alive AND d.representative IS NOT NULL
           AND (d.protectorate_id IS NULL OR d.protectorate_active)
           AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=c.season_id AND ef.id=d.fid AND ef.is_extinct=0)
           AND NOT EXISTS(
               SELECT 1 FROM diplomacy_truces t
               WHERE t.season_id=c.season_id AND t.faction_a=min(?2,d.fid) AND t.faction_b=max(?2,d.fid)
           )
           AND NOT {non_aggression}
         ON CONFLICT(season_id,faction_a,faction_b) DO NOTHING"
    );
    let n = sqlx::query(sqlx::AssertSqlSafe(insert_war_sql))
        .bind(war)
        .bind(joiner)
        .bind(now)
        .bind(joiner_attacking)
        .execute(&mut *db)
        .await?
        .rows_affected();
    let mut broken = Vec::new();
    // 防衛側の途中加盟は、全相手が停戦中でも待機に入る。単独の宣戦国も待機先に含める。
    if n > 0 || auto_defense {
        let insert_wait_sql = format!(
            "INSERT OR IGNORE INTO war_wait(war_id,attacker,defender)
             SELECT d.war_id,
                    CASE WHEN ?3 THEN ?2 ELSE d.fid END,
                    CASE WHEN ?3 THEN d.fid ELSE ?2 END
             FROM war_roster d
             JOIN campaigns c ON c.id=d.war_id
             JOIN diplomacy_truces t ON t.season_id=c.season_id
               AND t.faction_a=min(?2,d.fid) AND t.faction_b=max(?2,d.fid)
             WHERE d.war_id=?1 AND d.attacking!=?3 AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=d.war_id AND x.fid=?2 AND x.opponent=d.fid) AND d.joined=1 AND d.alive
               AND ((d.protectorate_id IS NULL AND (d.alliance_id IS NOT NULL OR (?4 AND d.seat IS NULL))) OR d.protectorate_active)
               AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=c.season_id AND ef.id=d.fid AND ef.is_extinct=0)
               AND NOT {non_aggression}"
        );
        let waiting = sqlx::query(sqlx::AssertSqlSafe(insert_wait_sql))
            .bind(war)
            .bind(joiner)
            .bind(joiner_attacking)
            .bind(auto_defense)
            .execute(&mut *db)
            .await?.rows_affected();
        // 未参戦席には既存の交戦・待機がない。署名済みの予約は対象を固定したまま残す。
        if n > 0 || waiting > 0 {
            sqlx::query("DELETE FROM war_offers WHERE war_id=?1 AND EXISTS(
              SELECT 1 FROM joint_fronts WHERE war_id=?1 AND ?2 IN (faction_a,faction_b)
                AND rep_a IN (sender,recipient) AND rep_b IN (sender,recipient))")
                .bind(war).bind(joiner).execute(&mut *db).await?;
        }
        sqlx::query("UPDATE war_members SET joined=1 WHERE war_id=? AND fid=?")
            .bind(war)
            .bind(joiner)
            .execute(&mut *db)
            .await?;
    }
    if n > 0 {
        broken = sqlx::query_scalar("UPDATE factions SET protection_remaining_ticks=0 WHERE protection_remaining_ticks>0 AND id IN
             (SELECT faction_a FROM diplomacy_wars WHERE war_id=?1 UNION SELECT faction_b FROM diplomacy_wars WHERE war_id=?1) RETURNING id")
            .bind(war).fetch_all(&mut *db).await?;
        broken.sort_unstable();

    }
    Ok((n, broken))
}

#[cfg(test)]
pub async fn resume(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
) -> Result<bool, sqlx::Error> {
    let tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut *db, season).await;
    resume_at_tick(db, season, a, b, tick).await
}

#[cfg(test)]
pub async fn resume_at_tick(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
    tick: i64,
) -> Result<bool, sqlx::Error> {
    let Some(outcome) = resume_detail(db, season, a, b).await? else { return Ok(false) };
    outcome.record_event(db, season, tick).await?;
    Ok(true)
}

#[derive(Clone,Copy)]
pub struct Resumption {
    pub(crate) war: i64,
    pub defender: i64,
    pub attacker: i64,
    pub joining: bool,
}

pub async fn resume_detail(
    db: &mut SqliteConnection,
    season: i64,
    a: i64,
    b: i64,
) -> Result<Option<Resumption>, sqlx::Error> {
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
        let before = active_factions(db, war).await?;
        let now = super::now_rfc3339();
        let resume_sql = format!(
            "INSERT OR IGNORE INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id)
            SELECT ?1,?2,?3,?4,?5,?6 WHERE EXISTS(SELECT 1 FROM war_roster d JOIN war_roster x ON x.war_id=d.war_id
            WHERE d.war_id=?6 AND d.fid IN (?2,?3) AND d.attacking=0 AND d.alive
              AND ((d.protectorate_id IS NULL AND d.alliance_id IS NOT NULL) OR d.protectorate_active)
              AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=?1 AND ef.id=d.fid AND ef.is_extinct=0)
              AND x.fid=?4 AND x.alive AND x.joined
              AND EXISTS(SELECT 1 FROM factions exf WHERE exf.season_id=?1 AND exf.id=x.fid AND exf.is_extinct=0)
              AND NOT EXISTS(SELECT 1 FROM alliance_members am1
                JOIN alliance_members am2 ON am2.season_id=am1.season_id AND am2.alliance_id=am1.alliance_id
                WHERE am1.season_id=?1 AND am1.faction_id=d.fid AND am2.faction_id=x.fid)
              AND NOT {}
              AND EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=?6 AND attacker_faction_id=x.fid))",
            prot_non_aggression_exists_sql("?1", "?2", "?3")
        );
        let n = sqlx::query(sqlx::AssertSqlSafe(resume_sql))
          .bind(season).bind(a).bind(b).bind(attacker).bind(&now).bind(war).execute(&mut *db).await?.rows_affected();
        if n > 0 {
            sqlx::query("UPDATE factions SET protection_remaining_ticks=0 WHERE season_id=? AND id IN (?,?)")
              .bind(season).bind(a).bind(b).execute(&mut *db).await?;
            let after = active_factions(db, war).await?;
            let entrants: Vec<i64> = after.into_iter().filter(|id| !before.contains(id)).collect();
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
            let defender = if attacker == a { b } else { a };
            let joining = entrants.contains(&defender);
            return Ok(Some(Resumption { war, defender, attacker, joining }));
        }
    }
    Ok(None)
}

impl Resumption {
    // Tick 内の一括停戦で取り消されなかった交戦だけを録画する。
    pub async fn record_event(self, db: &mut SqliteConnection, season: i64, tick: i64) -> Result<(), sqlx::Error> {
        if self.joining {
            let now = super::now_rfc3339();
            record_participation(db, self.war, &now, &[self.defender]).await?;
            alliance::sync_front(db, season, self.war, self.defender, &now, tick).await?;
        }
        let payload = serde_json::json!({
            "faction_id": self.defender,
            "war_id": self.war,
            "reason": "truce_expired",
            "targets": [self.attacker],
        });
        super::timelapse_diplomacy::record_timelapse_event_in_tx(
            db, season, tick,
            if self.joining { "war_joined" } else { "war_pair_started" },
            Some(self.defender), Some(self.attacker), &payload, &super::now_rfc3339(),
        ).await?;
        Ok(())
    }
}

// 交戦ペアが増えた時だけ記録する。正のキーは勢力、負のキーは同盟。
pub(super) async fn record_expansion(
    db: &mut SqliteConnection,
    war: i64,
    at: Option<&str>,
    entrants: &[i64],
) -> Result<(), sqlx::Error> {
    let Some((season, origin, target, attackers, defenders, attack_alliance, defense_alliance)) =
        sqlx::query_as::<_, (i64, i64, i64, i64, i64, Option<i64>, Option<i64>)>(
            "WITH active AS (
                SELECT faction_a fid FROM diplomacy_wars WHERE war_id=?1
                UNION SELECT faction_b FROM diplomacy_wars WHERE war_id=?1
             )
             SELECT c.season_id,c.origin,c.target,sum(r.attacking),sum(NOT r.attacking),
                    max(CASE WHEN r.attacking THEN r.alliance_id END),
                    max(CASE WHEN NOT r.attacking THEN r.alliance_id END)
             FROM campaigns c JOIN war_roster r ON r.war_id=c.id JOIN active USING(fid)
             WHERE c.id=?1 AND c.origin IS NOT NULL AND c.target IS NOT NULL GROUP BY c.id",
        ).bind(war).fetch_optional(&mut *db).await?
    else { return Ok(()) };
    let previous = sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
        "SELECT attack_key,defense_key,round,peak,world FROM campaign_history
         WHERE war_id=? ORDER BY id DESC LIMIT 1",
    ).bind(war).fetch_optional(&mut *db).await?;
    let (old_a, old_d, round, peak, world) = previous.unwrap_or((origin,target,0,0,0));
    let side = |old: i64, count: i64, alliance: Option<i64>| {
        if old > 0 && count > 1 { alliance.map_or(old, |id| -id) } else { old }
    };
    let a = side(old_a, attackers, attack_alliance);
    let d = side(old_d, defenders, defense_alliance);
    let round = if (a,d) == (old_a,old_d) { round } else { 0 };
    let recorded: &[i64] = if previous.is_some() { entrants } else { &[] };
    save_event(db, season, war, at, recorded,
        (a,d), (round,peak,world), attackers + defenders).await
}

async fn save_event(
    db: &mut SqliteConnection, season: i64, war: i64, at: Option<&str>, entrants: &[i64],
    (a,d): (i64,i64), (mut round,peak,_world): (i64,i64,i64), active: i64,
) -> Result<(), sqlx::Error> {
    if round == 0 {
        round = sqlx::query_scalar(
            "SELECT coalesce(max(round),0)+1 FROM campaign_history WHERE season_id=?
             AND min(attack_key,defense_key)=? AND max(attack_key,defense_key)=?",
        ).bind(season).bind(a.min(d)).bind(a.max(d)).fetch_one(&mut *db).await?;
    }
    let entrant = entrants.first().copied();
    let entrants_json = (!entrants.is_empty()).then(|| serde_json::json!(entrants).to_string());
    sqlx::query(
        "INSERT INTO campaign_history(season_id,war_id,at,entrant,entrants,attack_key,defense_key,round,peak,world)
         VALUES(?,?,?,?,?,?,?,?,?,0)",
    ).bind(season).bind(war).bind(at).bind(entrant).bind(entrants_json)
        .bind(a).bind(d).bind(round).bind(peak.max(active)).execute(db).await?;
    Ok(())
}

mod groups;
mod alliance;
pub(crate) use alliance::sync_alliance;
pub(crate) use groups::merge_related;

async fn record_participation(
    db: &mut SqliteConnection, war: i64, now: &str, entrants: &[i64],
) -> Result<(), sqlx::Error> {
    let parent = sqlx::query_scalar::<_, i64>("SELECT parent FROM campaign_groups WHERE war_id=?")
        .bind(war).fetch_optional(&mut *db).await?;
    if let Some(parent) = parent {
        groups::record(db, parent, Some(now), entrants, None).await
    } else {
        record_expansion(db, war, Some(now), entrants).await
    }
}

pub async fn list<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    // SQLite のサブクエリ境界では JSON の型情報が失われるため、配列を明示する。
    // v33 の既存トリガーが保存した history / members は配列・文字列の両方を読み取る。
    // 開戦と同時に統合された旧戦線だけ、固有の宣戦記録を読み取り時に補う。
    // 正常な日時にはイベントを検索しない。元データや停戦確認用の日時は更新しない。
    let rows=sqlx::query_scalar::<_,String>(super::ceasefires::schedule_query!(", declarations AS MATERIALIZED (
        SELECT faction_a,faction_b,json_extract(payload_json,'$.war_id') wid,
               CASE WHEN count(*)=1 AND julianday(created_at) IS NOT NULL AND created_at LIKE '____-__-__T%'
                    THEN created_at END opened
        FROM timelapse_events
        WHERE season_id=?1 AND kind='war_declared' AND json_valid(payload_json)
          AND json_extract(payload_json,'$.attacker')=faction_a
          AND json_extract(payload_json,'$.defender')=faction_b
        GROUP BY faction_a,faction_b,json_extract(payload_json,'$.war_id')
    )
    SELECT json_object(
        'id',c.id,'attacker',c.origin,'defender',c.target,'started_at',
        CASE WHEN c.started_at=cast(?1 AS TEXT) AND g.parent IS NOT NULL
              AND NOT EXISTS(SELECT 1 FROM campaign_history WHERE war_id=c.id)
             THEN coalesce((SELECT opened FROM declarations WHERE wid=c.id AND faction_a=c.origin AND faction_b=c.target),c.started_at)
             ELSE c.started_at END,
        'attack_name',c.attack_name,'defense_name',c.defense_name,
        'history',json((SELECT json_group_array(json(event)) FROM
            (SELECT event FROM campaign_events WHERE war_id=c.id ORDER BY id))),
        'parent_id',g.parent,
        'group_info',CASE WHEN c.id=(SELECT min(war_id) FROM campaign_groups
            WHERE parent=g.parent AND archived IS NULL) THEN json_object(
          'attack_name',g.attack_name,'defense_name',g.defense_name,
          'history',json((SELECT json_group_array(json(event)) FROM
             (SELECT event FROM campaign_events WHERE war_id=-g.parent ORDER BY id))),
          'archived',json((SELECT json_group_array(json_replace(archived,
             '$.started_at',CASE WHEN archived->>'$.started_at'=cast(?1 AS TEXT)
               AND json_array_length(json_extract(archived,'$.history'))=0
               THEN coalesce((SELECT opened FROM declarations WHERE wid=campaign_groups.war_id
                    AND wid=archived->>'$.id' AND faction_a=archived->>'$.attacker' AND faction_b=archived->>'$.defender'),
                    archived->>'$.started_at') ELSE archived->>'$.started_at' END,
             '$.history',json(json_extract(archived,'$.history')),
             '$.members',json(json_extract(archived,'$.members')))) FROM campaign_groups
             WHERE parent=g.parent AND archived IS NOT NULL))) END,
        'members',json((SELECT json_group_array(json_object('id',fid,'name',name,
          'current_name',COALESCE((SELECT f.name FROM factions f WHERE f.season_id=c.season_id AND f.id=war_roster.fid),name),
          'alliance_id',alliance_id,
          'seat_expired',(seat IS NOT NULL AND alliance_id IS NULL),
          'protectorate_id',protectorate_id,
          'protectorate_active',protectorate_active,
          'defense_invite_active',defense_invite_active,
          'attacking',attacking,'leader',representative,'joined',joined,
          'alive',(alive AND EXISTS(SELECT 1 FROM factions ef WHERE ef.season_id=c.season_id AND ef.id=war_roster.fid AND ef.is_extinct=0)),
          'captured',captured,'lost',lost))
          FROM war_roster WHERE war_id=c.id)),
        'waiting',json((SELECT json_group_array(json_array(attacker,defender)) FROM war_wait WHERE war_id=c.id)),
        'closed',json((SELECT json_group_array(json_array(fid,opponent)) FROM closed_opponents WHERE war_id=c.id)),
        'effective_in',(SELECT effective_tick-ticks FROM classified s CROSS JOIN membership_clock
          WHERE s.war_id=c.id AND EXISTS(SELECT 1 FROM war_joint WHERE war_id=c.id)
          AND NOT EXISTS(SELECT 1 FROM war_joint j WHERE j.war_id=c.id AND
            (j.rep_a NOT IN (rep1,rep2) OR j.rep_b NOT IN (rep1,rep2)
             OR (s.signed_pairs IS NOT NULL AND (j.faction_a,j.faction_b) NOT IN
                (SELECT value->>0,value->>1 FROM json_each(s.signed_pairs)))))),
        'schedules',json((SELECT json_group_array(json_object('from',rep1,'to',rep2,
          'effective_in',effective_tick-ticks,'conditional',s.terms_json!='[]','changed',s.changed,'pairs',json(s.signed_pairs)))
          FROM classified s CROSS JOIN membership_clock WHERE s.war_id=c.id
            AND rep1 IS NOT NULL AND rep2 IS NOT NULL AND (s.signed_pairs IS NOT NULL OR EXISTS(
            SELECT 1 FROM war_joint j WHERE j.war_id=c.id AND j.rep_a IN (rep1,rep2) AND j.rep_b IN (rep1,rep2))))),
        'offers',json((SELECT json_group_array(json_object('id',war_offers.id,'conditional',war_offers.terms_json!='[]','from',sender,'to',recipient,
          'expires_in',expires_tick-ticks,'effective_in',effective_tick-ticks)) FROM war_offers CROSS JOIN membership_clock WHERE war_id=c.id)))
        FROM campaigns c LEFT JOIN campaign_groups g ON g.war_id=c.id
          WHERE c.season_id=?1 AND (g.parent IS NOT NULL OR c.attack_name IS NOT NULL OR c.defense_name IS NOT NULL
          OR EXISTS(SELECT 1 FROM campaign_history WHERE war_id=c.id)
          OR EXISTS(SELECT 1 FROM war_members WHERE war_id=c.id AND protectorate_id IS NOT NULL)) ORDER BY c.id DESC"))
        .bind(season).fetch_all(exec).await?;
    rows.into_iter()
        .map(|s| serde_json::from_str(&s).map_err(|e| sqlx::Error::Decode(Box::new(e))))
        .collect()
}

pub(crate) async fn load_pairs<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Sqlite>, season: i64,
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
         WHERE w.season_id = ?1
           AND (w.faction_a IN (SELECT value FROM json_each(?2))
             OR w.faction_b IN (SELECT value FROM json_each(?2)))
           AND NOT EXISTS (
               SELECT 1 FROM factions f
               WHERE f.season_id = w.season_id
                 AND (f.id = w.faction_a OR f.id = w.faction_b)
                 AND f.is_extinct != 0
           )",
    )
    .bind(season)
    .bind(serde_json::json!(owners).to_string())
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

/// 代表復帰で以前の同意が復活しないよう、委譲と同じTXで旧代表の草案を破棄する。
pub(crate) async fn invalidate_peace_demands(
    conn: &mut sqlx::SqliteConnection, alliance: i64, former: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM peace_demands WHERE offer_id IS NULL AND ?1 IN (own_rep,enemy_rep)
        AND war_id IN (SELECT war_id FROM war_roster WHERE alliance_id=?2)")
        .bind(former).bind(alliance).execute(conn).await?;
    Ok(())
}

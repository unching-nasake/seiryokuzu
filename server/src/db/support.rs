use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub type Support = HashMap<(u16, u16), Arc<[u16]>>;

#[cfg(test)]
tokio::task_local! {
    pub(crate) static SCOPED_COUNTS: std::cell::Cell<(usize, usize)>;
    pub(crate) static SUPPORT_READS: std::cell::Cell<usize>;
}

// 元単独席（seat IS NULL）は支援のみ現所属を使い、代表は変えない。失効した非NULL席は復活させない。
// 手動操作では対象との交戦記録を先に絞り、同じ戦争の加盟記録・有効な保護国関係だけを調べる。
pub async fn for_action(
    pool: &SqlitePool,
    season: i64,
    actor: u16,
    target: u16,
) -> Result<Option<Vec<u16>>, sqlx::Error> {
    #[cfg(test)]
    let _ = SUPPORT_READS.try_with(|count| count.set(count.get() + 1));
    let mut ids = if target == 0 {
        sqlx::query_scalar::<_, u16>(
            "SELECT faction_id FROM alliance_members WHERE alliance_id=(
                SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2)
             UNION
             SELECT suzerain_faction_id FROM protectorates WHERE season_id=?1 AND protectorate_faction_id=?2
             UNION
             SELECT protectorate_faction_id FROM protectorates WHERE season_id=?1 AND suzerain_faction_id=?2
             UNION
             SELECT ?2 WHERE EXISTS(
                SELECT 1 FROM protectorates WHERE season_id=?1 AND (suzerain_faction_id=?2 OR protectorate_faction_id=?2)
             )",
        )
        .bind(season)
        .bind(actor)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_scalar::<_, u16>(
            "SELECT p.fid
             FROM diplomacy_wars w JOIN war_members p ON p.war_id=w.war_id
             JOIN alliance_members m ON m.season_id=?1 AND m.faction_id=p.fid AND (p.seat=m.id OR p.seat IS NULL)
             JOIN diplomacy_wars t ON t.season_id=?1 AND t.faction_a=min(p.fid,?3) AND t.faction_b=max(p.fid,?3) AND t.war_id=w.war_id
             WHERE w.season_id=?1 AND w.faction_a=min(?2,?3) AND w.faction_b=max(?2,?3)
               AND EXISTS(SELECT 1 FROM war_members me JOIN alliance_members am ON (am.id=me.seat OR me.seat IS NULL)
                          WHERE me.war_id=w.war_id AND me.fid=?2 AND am.faction_id=?2
                            AND am.season_id=?1 AND am.alliance_id=m.alliance_id)
             UNION
             SELECT partner_fid FROM (
                 SELECT pr.suzerain_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
                 FROM protectorates pr
                 WHERE pr.season_id=?1 AND pr.protectorate_faction_id=?2
                 UNION ALL
                 SELECT pr.protectorate_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
                 FROM protectorates pr
                 WHERE pr.season_id=?1 AND pr.suzerain_faction_id=?2
             ) rel
             JOIN diplomacy_wars w_self ON w_self.season_id=?1 AND w_self.faction_a=min(?2,?3) AND w_self.faction_b=max(?2,?3)
             JOIN diplomacy_wars w_partner ON w_partner.season_id=?1 AND w_partner.faction_a=min(rel.partner_fid,?3) AND w_partner.faction_b=max(rel.partner_fid,?3)
               AND w_partner.war_id=w_self.war_id
             JOIN war_members wm_suz ON wm_suz.war_id=w_self.war_id AND wm_suz.protectorate_id=rel.pr_id
             JOIN war_members wm_sub ON wm_sub.war_id=w_self.war_id AND wm_sub.fid=rel.subj_fid AND wm_sub.joined=1
             UNION
             SELECT ?2 WHERE EXISTS(
                 SELECT 1 FROM (
                     SELECT pr.suzerain_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
                     FROM protectorates pr WHERE pr.season_id=?1 AND pr.protectorate_faction_id=?2
                     UNION ALL
                     SELECT pr.protectorate_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
                     FROM protectorates pr WHERE pr.season_id=?1 AND pr.suzerain_faction_id=?2
                 ) rel
                 JOIN diplomacy_wars w_self ON w_self.season_id=?1 AND w_self.faction_a=min(?2,?3) AND w_self.faction_b=max(?2,?3)
                 JOIN diplomacy_wars w_partner ON w_partner.season_id=?1 AND w_partner.faction_a=min(rel.partner_fid,?3) AND w_partner.faction_b=max(rel.partner_fid,?3)
                   AND w_partner.war_id=w_self.war_id
                 JOIN war_members wm_suz ON wm_suz.war_id=w_self.war_id AND wm_suz.protectorate_id=rel.pr_id
                 JOIN war_members wm_sub ON wm_sub.war_id=w_self.war_id AND wm_sub.fid=rel.subj_fid AND wm_sub.joined=1
             )",
        )
        .bind(season)
        .bind(actor)
        .bind(target)
        .fetch_all(pool)
        .await?
    };
    ids.sort_unstable();
    ids.dedup();
    // 自勢力が脱退・再加盟または保護解除した場合も旧戦争では支援を受けられない。
    Ok((ids.len() > 1 && ids.contains(&actor)).then_some(ids))
}

pub async fn load(
    pool: &SqlitePool,
    season: i64,
    excluded: &HashSet<u16>,
) -> Result<Support, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    load_in_tx(&mut conn, season, excluded).await
}

/// 港を利用し得る直接の同盟国・宗主国・保護国を広めに抽出する。
/// 実際の資格は同一書込TX内で戦争ごとの加盟記録から判定する。
pub(crate) async fn potential_port_users(
    conn: &mut sqlx::SqliteConnection,
    season: i64,
    ids: &[u16],
) -> Result<Vec<u16>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH changed(id) AS (SELECT value FROM json_each(?2))
         SELECT faction_id FROM alliance_members WHERE season_id=?1 AND alliance_id IN
            (SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id IN changed)
         UNION SELECT suzerain_faction_id FROM protectorates
            WHERE season_id=?1 AND protectorate_faction_id IN changed
         UNION SELECT protectorate_faction_id FROM protectorates
            WHERE season_id=?1 AND suzerain_faction_id IN changed",
    ).bind(season).bind(serde_json::json!(ids).to_string()).fetch_all(conn).await
}

pub async fn load_in_tx(
    conn: &mut sqlx::SqliteConnection,
    season: i64,
    excluded: &HashSet<u16>,
) -> Result<Support, sqlx::Error> {
    #[cfg(test)]
    let _ = SUPPORT_READS.try_with(|count| count.set(count.get() + 1));
    load_scoped_in_tx(conn, season, excluded, None).await
}

pub(crate) async fn load_scoped_in_tx(
    conn: &mut sqlx::SqliteConnection,
    season: i64,
    excluded: &HashSet<u16>,
    owners: Option<&[u16]>,
) -> Result<Support, sqlx::Error> {
    // 対象自身への支援に加え、包囲側の共同参戦判定に使う逆方向も残す。
    let needed = |id: u16, enemy: u16| owners.is_none_or(|ids| ids.contains(&id) || ids.contains(&enemy));
    let scope = owners.map(|ids| serde_json::json!(ids).to_string());
    let members = sqlx::query_as::<_, (u16, i64)>(
        if owners.is_some() {
            "SELECT faction_id, alliance_id FROM alliance_members
             WHERE season_id=?1 AND alliance_id IN (
                 SELECT alliance_id FROM alliance_members
                 WHERE season_id=?1 AND faction_id IN (SELECT value FROM json_each(?2))
             )"
        } else {
            "SELECT faction_id, alliance_id FROM alliance_members WHERE season_id=?1"
        },
    )
    .bind(season);
    let members = if let Some(ids) = &scope {
        members.bind(ids).fetch_all(&mut *conn).await?
    } else {
        members.fetch_all(&mut *conn).await?
    };
    let mut by_owner_enemy: HashMap<(u16, u16), HashSet<u16>> = HashMap::new();
    let mut alliance_groups: HashMap<(i64, i64, u16), Vec<u16>> = HashMap::new();
    for &(id, a) in &members {
        if !excluded.contains(&id) {
            alliance_groups.entry((a, 0, 0)).or_default().push(id);
        }
    }
    if owners.is_some() || members.len() > 1 {
        // 局地判定は両方向の対象ペアから必要な同盟・敵の組を一度だけ求める。
        // 同じ戦役でも敵を共有しない加盟国や、脱退後に再加盟した席は含めない。
        let rows = if let Some(ids) = &scope {
            sqlx::query_as::<_, (i64, i64, u16, u16)>(
                "WITH targets(id) AS (SELECT value FROM json_each(?2)),
                 pairs AS (
                   SELECT faction_a a, faction_b b, war_id FROM diplomacy_wars
                   WHERE season_id=?1 AND (faction_a IN targets OR faction_b IN targets)
                 ), sides(actor,enemy,war) AS (
                   SELECT a,b,war_id FROM pairs UNION ALL SELECT b,a,war_id FROM pairs
                 ), needed AS (
                   SELECT DISTINCT m.alliance_id aid, s.war, s.enemy FROM sides s
                   JOIN war_members me ON me.war_id=s.war AND me.fid=s.actor
                   JOIN alliance_members m ON m.season_id=?1 AND m.faction_id=me.fid AND (m.id=me.seat OR me.seat IS NULL)
                 )
                 SELECT n.aid,n.war,p.fid,n.enemy FROM needed n
                 CROSS JOIN alliance_members m ON m.alliance_id=n.aid AND m.season_id=?1
                 CROSS JOIN war_members p ON p.war_id=n.war AND p.fid=m.faction_id AND (p.seat=m.id OR p.seat IS NULL)
                 CROSS JOIN diplomacy_wars w ON w.season_id=?1 AND w.war_id=n.war
                   AND w.faction_a=min(p.fid,n.enemy) AND w.faction_b=max(p.fid,n.enemy)",
            ).bind(season).bind(ids).fetch_all(&mut *conn).await?
        } else {
            sqlx::query_as::<_, (i64, i64, u16, u16)>(
                "SELECT m.alliance_id,p.war_id,p.fid,
                 CASE WHEN w.faction_a=p.fid THEN w.faction_b ELSE w.faction_a END enemy
                 FROM diplomacy_wars w CROSS JOIN war_members p ON p.war_id=w.war_id AND p.fid IN(w.faction_a,w.faction_b)
                 JOIN alliance_members m ON m.season_id=?1 AND m.faction_id=p.fid AND (p.seat=m.id OR p.seat IS NULL) WHERE w.season_id=?1",
            ).bind(season).fetch_all(&mut *conn).await?
        };
        for (a, war, id, enemy) in rows {
            if !excluded.contains(&id) && !excluded.contains(&enemy) {
                alliance_groups.entry((a, war, enemy)).or_default().push(id);
            }
        }
    }
    let mut result = Support::new();
    for ((_, _, enemy), mut ids) in alliance_groups {
        if ids.len() < 2 {
            continue;
        }
        if !ids.iter().any(|&id| needed(id, enemy)) { continue; }
        ids.sort_unstable();
        ids.dedup();
        if ids.len() < 2 { continue; }
        #[cfg(test)]
        if owners.is_some() {
            let _ = SCOPED_COUNTS.try_with(|n| n.set((n.get().0, n.get().1 + 1)));
        }
        let allies: Arc<[u16]> = ids.into();
        for &id in allies.iter().filter(|&&id| needed(id, enemy)) {
            #[cfg(test)]
            if owners.is_some() {
                let _ = SCOPED_COUNTS.try_with(|n| n.set((n.get().0 + 1, n.get().1)));
            }
            result.insert((id, enemy), allies.clone());
        }
    }

    // 保護国⇔宗主国の空き地支援および共同参戦支援を統合
    let prot_rows = if let Some(ids) = &scope {
        sqlx::query_as::<_, (i64, u16, u16)>(
            "SELECT id, suzerain_faction_id, protectorate_faction_id FROM protectorates
             WHERE season_id=?1 AND (
                 suzerain_faction_id IN (SELECT value FROM json_each(?2)) OR
                 protectorate_faction_id IN (SELECT value FROM json_each(?2))
             )",
        )
        .bind(season)
        .bind(ids)
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query_as::<_, (i64, u16, u16)>(
            "SELECT id, suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id=?1",
        )
        .bind(season)
        .fetch_all(&mut *conn)
        .await?
    };
    if owners.is_some() || !prot_rows.is_empty() {
        for &(_, suz, sub) in &prot_rows {
            if !excluded.contains(&suz) && !excluded.contains(&sub) {
                for id in [suz, sub] {
                    if needed(id, 0) {
                        by_owner_enemy.entry((id, 0)).or_default().extend([suz, sub]);
                    }
                }
            }
        }
        let prot_war_rows = sqlx::query_as::<_, (u16, u16, u16)>(
            "SELECT pr.suzerain_faction_id, pr.protectorate_faction_id,
                    CASE WHEN ws.faction_a=pr.suzerain_faction_id THEN ws.faction_b ELSE ws.faction_a END enemy
             FROM protectorates pr
             JOIN war_members wm_suz ON wm_suz.protectorate_id=pr.id AND wm_suz.fid=pr.suzerain_faction_id AND wm_suz.joined=1
             JOIN war_members wm_sub ON wm_sub.war_id=wm_suz.war_id AND wm_sub.fid=pr.protectorate_faction_id AND wm_sub.joined=1
             JOIN diplomacy_wars ws ON ws.season_id=pr.season_id AND ws.war_id=wm_suz.war_id
               AND pr.suzerain_faction_id IN (ws.faction_a, ws.faction_b)
             JOIN diplomacy_wars wp ON wp.season_id=pr.season_id AND wp.war_id=wm_suz.war_id
               AND wp.faction_a=min(pr.protectorate_faction_id, CASE WHEN ws.faction_a=pr.suzerain_faction_id THEN ws.faction_b ELSE ws.faction_a END)
               AND wp.faction_b=max(pr.protectorate_faction_id, CASE WHEN ws.faction_a=pr.suzerain_faction_id THEN ws.faction_b ELSE ws.faction_a END)
             WHERE pr.season_id=?1 AND (?2 IS NULL OR
                ws.faction_a IN (SELECT value FROM json_each(?2)) OR
                ws.faction_b IN (SELECT value FROM json_each(?2)) OR
                pr.protectorate_faction_id IN (SELECT value FROM json_each(?2)))",
        )
        .bind(season)
        .bind(&scope)
        .fetch_all(&mut *conn)
        .await?;
        for (suz, sub, enemy) in prot_war_rows {
            if !excluded.contains(&suz) && !excluded.contains(&sub) && !excluded.contains(&enemy) {
                for id in [suz, sub] {
                    if needed(id, enemy) {
                        by_owner_enemy.entry((id, enemy)).or_default().extend([suz, sub]);
                    }
                }
            }
        }
    }

    for ((owner, enemy), mut set) in by_owner_enemy {
        if let Some(allies) = result.get(&(owner, enemy)) {
            set.extend(allies.iter().copied());
        }
        if set.len() < 2 {
            continue;
        }
        let mut ids: Vec<u16> = set.into_iter().collect();
        ids.sort_unstable();
        result.insert((owner, enemy), ids.into());
    }
    Ok(result)
}

/// 指定勢力 `fid` の平時含む領土経由補給グループ `(fid, 0)` を取得する
/// （同一同盟の現加盟国および直接の宗主国・保護国。滅亡勢力を除外）。
pub async fn for_faction_transit(
    pool: &SqlitePool,
    season: i64,
    fid: u16,
) -> Result<Option<Arc<[u16]>>, sqlx::Error> {
    if fid == 0 {
        return Ok(None);
    }
    let mut ids: Vec<u16> = sqlx::query_scalar(
        "SELECT faction_id FROM alliance_members
         WHERE season_id=?1 AND alliance_id=(
             SELECT alliance_id FROM alliance_members WHERE season_id=?1 AND faction_id=?2
         )
         AND NOT EXISTS (
             SELECT 1 FROM factions xf WHERE xf.season_id=?1 AND xf.id=alliance_members.faction_id AND xf.is_extinct != 0
         )
         UNION
         SELECT suzerain_faction_id FROM protectorates
         WHERE season_id=?1 AND protectorate_faction_id=?2
           AND NOT EXISTS (
               SELECT 1 FROM factions xf WHERE xf.season_id=?1 AND xf.id=protectorates.suzerain_faction_id AND xf.is_extinct != 0
           )
         UNION
         SELECT protectorate_faction_id FROM protectorates
         WHERE season_id=?1 AND suzerain_faction_id=?2
           AND NOT EXISTS (
               SELECT 1 FROM factions xf WHERE xf.season_id=?1 AND xf.id=protectorates.protectorate_faction_id AND xf.is_extinct != 0
           )
         UNION
         SELECT ?2 WHERE EXISTS (
             SELECT 1 FROM protectorates WHERE season_id=?1 AND (suzerain_faction_id=?2 OR protectorate_faction_id=?2)
         )",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(pool)
    .await?;
    ids.sort_unstable();
    ids.dedup();
    Ok((ids.len() >= 2 && ids.contains(&fid)).then(|| ids.into()))
}

/// 指定勢力が受ける対敵参戦同盟・保護国マップ `(fid, enemy) -> 支援勢力ID一覧` を取得する
pub async fn for_faction(
    pool: &SqlitePool,
    season: i64,
    fid: u16,
) -> Result<Support, sqlx::Error> {
    #[cfg(test)]
    let _ = SUPPORT_READS.try_with(|count| count.set(count.get() + 1));
    if fid == 0 {
        return Ok(Support::new());
    }
    let rows = sqlx::query_as::<_, (i64, u16, u16)>(
        "WITH war_allies AS MATERIALIZED (
            SELECT my_p.war_id, p.fid
            FROM alliance_members my_m
            CROSS JOIN war_members my_p ON (my_p.seat=my_m.id OR my_p.seat IS NULL) AND my_p.fid=?2
            CROSS JOIN alliance_members m ON m.alliance_id=my_m.alliance_id
            CROSS JOIN war_members p ON p.war_id=my_p.war_id AND p.fid=m.faction_id AND (p.seat=m.id OR p.seat IS NULL)
            WHERE my_m.season_id=?1 AND my_m.faction_id=?2
              AND NOT EXISTS (
                  SELECT 1 FROM factions af
                  WHERE af.season_id=?1 AND af.id=m.faction_id AND af.is_extinct != 0
              )
        )
        SELECT w.war_id, a.fid,
        CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END enemy
        FROM alliance_members my_m
        CROSS JOIN war_members my_p ON (my_p.seat=my_m.id OR my_p.seat IS NULL) AND my_p.fid=?2
        CROSS JOIN diplomacy_wars w ON w.war_id=my_p.war_id AND w.season_id=?1 AND ?2 IN(w.faction_a,w.faction_b)
        CROSS JOIN war_allies a ON a.war_id=w.war_id
        CROSS JOIN diplomacy_wars t ON t.season_id=?1
          AND t.faction_a=min(a.fid, CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END)
          AND t.faction_b=max(a.fid, CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END)
          AND t.war_id=w.war_id
        WHERE my_m.season_id=?1 AND my_m.faction_id=?2
          AND NOT EXISTS (
              SELECT 1 FROM factions xf
              WHERE xf.season_id=?1
                AND xf.id IN (?2, CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END)
                AND xf.is_extinct != 0
          )",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(pool)
    .await?;

    let mut by_enemy: HashMap<u16, HashSet<u16>> = HashMap::new();
    let mut ally_groups: HashMap<(i64, u16), Vec<u16>> = HashMap::new();
    for (war, id, enemy) in rows {
        ally_groups.entry((war, enemy)).or_default().push(id);
    }
    for ((_, enemy), ids) in ally_groups {
        if ids.len() >= 2 && ids.contains(&fid) {
            by_enemy.entry(enemy).or_default().extend(ids);
        }
    }

    // 保護国⇔宗主国の共同参戦支援も統合
    let prot_rows = sqlx::query_as::<_, (u16, u16)>(
        "SELECT rel.partner_fid,
                CASE WHEN w_self.faction_a=?2 THEN w_self.faction_b ELSE w_self.faction_a END enemy
         FROM (
             SELECT pr.suzerain_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
             FROM protectorates pr WHERE pr.season_id=?1 AND pr.protectorate_faction_id=?2
             UNION ALL
             SELECT pr.protectorate_faction_id AS partner_fid, pr.id AS pr_id, pr.protectorate_faction_id AS subj_fid
             FROM protectorates pr WHERE pr.season_id=?1 AND pr.suzerain_faction_id=?2
         ) rel
         JOIN diplomacy_wars w_self ON w_self.season_id=?1 AND ?2 IN (w_self.faction_a, w_self.faction_b)
         JOIN diplomacy_wars w_partner ON w_partner.season_id=?1 AND w_partner.war_id=w_self.war_id
           AND w_partner.faction_a=min(rel.partner_fid, CASE WHEN w_self.faction_a=?2 THEN w_self.faction_b ELSE w_self.faction_a END)
           AND w_partner.faction_b=max(rel.partner_fid, CASE WHEN w_self.faction_a=?2 THEN w_self.faction_b ELSE w_self.faction_a END)
         JOIN war_members wm_suz ON wm_suz.war_id=w_self.war_id AND wm_suz.protectorate_id=rel.pr_id AND wm_suz.joined=1
         JOIN war_members wm_sub ON wm_sub.war_id=w_self.war_id AND wm_sub.fid=rel.subj_fid AND wm_sub.joined=1
         WHERE NOT EXISTS (
             SELECT 1 FROM factions xf
             WHERE xf.season_id=?1
               AND xf.id IN (?2, rel.partner_fid, CASE WHEN w_self.faction_a=?2 THEN w_self.faction_b ELSE w_self.faction_a END)
               AND xf.is_extinct != 0
         )",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(pool)
    .await?;
    for (partner, enemy) in prot_rows {
        by_enemy.entry(enemy).or_default().extend([fid, partner]);
    }

    let mut result = Support::new();
    for (enemy, set) in by_enemy {
        if set.len() < 2 || !set.contains(&fid) {
            continue;
        }
        let mut ids: Vec<u16> = set.into_iter().collect();
        ids.sort_unstable();
        result.insert((fid, enemy), ids.into());
    }
    Ok(result)
}

/// 指定勢力 `fid` の対敵海上補給支援 `(fid, enemy)` と、
/// `fid` と交戦中の敵勢力 `enemy` の対 `fid` 共同参戦支援 `(enemy, fid)` のみを取得する。
/// 無関係な同盟・戦役は `diplomacy_wars` 側で `fid` に絞るため、全体の規模に比例しにくい。
pub async fn for_faction_and_enemies(
    pool: &SqlitePool,
    season: i64,
    fid: u16,
) -> Result<Support, sqlx::Error> {
    if fid == 0 {
        return Ok(Support::new());
    }
    let mut result = for_faction(pool, season, fid).await?;

    // 敵側の同盟共同参戦: fid が参加する war_id のみに絞り、同じ現行同盟 seat で fid と交戦中の敵同士をまとめる
    let enemy_ally_rows = sqlx::query_as::<_, (i64, i64, u16)>(
        "WITH my_wars AS MATERIALIZED (
            SELECT w.war_id,
                   CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END AS enemy
            FROM diplomacy_wars w
            WHERE w.season_id=?1 AND ?2 IN (w.faction_a, w.faction_b)
              AND NOT EXISTS (
                  SELECT 1 FROM factions xf
                  WHERE xf.season_id=?1
                    AND xf.id IN (?2, CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END)
                    AND xf.is_extinct != 0
              )
        )
        SELECT m.alliance_id, mw.war_id, mw.enemy
        FROM my_wars mw
        JOIN alliance_members m ON m.season_id=?1 AND m.faction_id=mw.enemy
        JOIN war_members p ON p.war_id=mw.war_id AND p.fid=mw.enemy AND (p.seat=m.id OR p.seat IS NULL)",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(pool)
    .await?;

    let mut enemy_by_owner: HashMap<u16, HashSet<u16>> = HashMap::new();
    let mut enemy_ally_groups: HashMap<(i64, i64), Vec<u16>> = HashMap::new();
    for (aid, war_id, enemy) in enemy_ally_rows {
        enemy_ally_groups.entry((aid, war_id)).or_default().push(enemy);
    }
    for (_, ids) in enemy_ally_groups {
        if ids.len() < 2 {
            continue;
        }
        for &eid in &ids {
            enemy_by_owner
                .entry(eid)
                .or_default()
                .extend(ids.iter().copied());
        }
    }

    // 敵側の保護国⇔宗主国共同参戦: fid が参加する war_id のみに絞る
    let enemy_prot_rows = sqlx::query_as::<_, (u16, u16)>(
        "WITH my_wars AS MATERIALIZED (
            SELECT w.war_id,
                   CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END AS enemy
            FROM diplomacy_wars w
            WHERE w.season_id=?1 AND ?2 IN (w.faction_a, w.faction_b)
              AND NOT EXISTS (
                  SELECT 1 FROM factions xf
                  WHERE xf.season_id=?1
                    AND xf.id IN (?2, CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END)
                    AND xf.is_extinct != 0
              )
        )
        SELECT pr.suzerain_faction_id, pr.protectorate_faction_id
        FROM my_wars ws
        JOIN protectorates pr ON pr.season_id=?1 AND pr.suzerain_faction_id=ws.enemy
        JOIN my_wars wp ON wp.war_id=ws.war_id AND wp.enemy=pr.protectorate_faction_id
        JOIN war_members wm_suz ON wm_suz.war_id=ws.war_id AND wm_suz.protectorate_id=pr.id
          AND wm_suz.fid=pr.suzerain_faction_id AND wm_suz.joined=1
        JOIN war_members wm_sub ON wm_sub.war_id=ws.war_id
          AND wm_sub.fid=pr.protectorate_faction_id AND wm_sub.joined=1",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(pool)
    .await?;

    for (suz, sub) in enemy_prot_rows {
        enemy_by_owner.entry(suz).or_default().extend([suz, sub]);
        enemy_by_owner.entry(sub).or_default().extend([suz, sub]);
    }

    for (enemy, set) in enemy_by_owner {
        if set.len() < 2 {
            continue;
        }
        let mut ids: Vec<u16> = set.into_iter().collect();
        ids.sort_unstable();
        result.insert((enemy, fid), ids.into());
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema::create_schema;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn setup_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        create_schema(&pool).await.unwrap();
        pool
    }

    #[tokio::test]
    async fn for_faction_matches_load_and_handles_rejoin_and_multiple_enemies() {
        let pool = setup_pool().await;
        // シーズン1: 同盟10(勢力2,3), 同盟20(勢力4), 無所属(勢力1,5,6)
        sqlx::query(
            "INSERT INTO alliances(id, season_id, name, color_id) VALUES (10, 1, 'A1', 1), (20, 1, 'A2', 2)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(id, season_id, alliance_id, faction_id)
             VALUES (100, 1, 10, 2), (101, 1, 10, 3), (102, 1, 20, 4)",
        )
        .execute(&pool)
        .await
        .unwrap();
        // 戦争1: 勢力1・5(攻撃) vs 勢力2・3・4(防衛)。勢力2は1・5両方と交戦、勢力3は1のみと交戦
        sqlx::query(
            "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
             VALUES (1, 1, 2, '', 1), (1, 1, 3, '', 1), (1, 1, 4, '', 1), (1, 2, 5, '', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
             VALUES (1, 1, 'F1', NULL, 1, 1), (1, 5, 'F5', NULL, 1, 1),
                    (1, 2, 'F2', 100, 0, 1), (1, 3, 'F3', 101, 0, 1), (1, 4, 'F4', 102, 0, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        // 戦争2: 旧seat(999)で参戦した戦争（脱退・再加盟後の旧戦争扱い）
        sqlx::query(
            "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
             VALUES (1, 2, 6, '', 2), (1, 3, 6, '', 2)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
             VALUES (2, 6, 'F6', NULL, 1, 1), (2, 2, 'F2', 999, 0, 1), (2, 3, 'F3', 101, 0, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();

        // 勢力2: 敵1に対してのみ勢力3の参戦支援あり。敵5(勢力3未交戦)・敵6(旧seat)は対象外
        let sup2 = for_faction(&pool, 1, 2).await.unwrap();
        assert_eq!(sup2.len(), 1);
        let mut allies: Vec<u16> = sup2.get(&(2, 1)).unwrap().to_vec();
        allies.sort_unstable();
        assert_eq!(allies, vec![2, 3]);

        // load() の結果のうち fid=2 の対敵エントリと完全一致すること
        let loaded = load(&pool, 1, &HashSet::new()).await.unwrap();
        let loaded_for_2: Vec<u16> = {
            let mut v = loaded.get(&(2, 1)).unwrap().to_vec();
            v.sort_unstable();
            v
        };
        assert_eq!(allies, loaded_for_2);
        assert!(!loaded.contains_key(&(2, 5)));
        assert!(!loaded.contains_key(&(2, 6)));

        // 未加盟勢力・別同盟単独勢力は空
        assert!(for_faction(&pool, 1, 1).await.unwrap().is_empty());
        assert!(for_faction(&pool, 1, 4).await.unwrap().is_empty());
        assert!(for_faction(&pool, 1, 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn for_faction_matches_load_in_large_war_with_partial_ally_participation() {
        let pool = setup_pool().await;
        sqlx::query(
            "INSERT INTO alliances(id, season_id, name, color_id) VALUES (10, 1, 'A1', 1), (20, 1, 'A2', 2)",
        )
        .execute(&pool)
        .await
        .unwrap();

        // 同盟10: 勢力1..=20（うち参戦は1,2のみ、勢力3は旧seat参戦）
        for fid in 1..=20_i64 {
            sqlx::query(
                "INSERT INTO alliance_members(id, season_id, alliance_id, faction_id) VALUES (?, 1, 10, ?)",
            )
            .bind(100 + fid)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        }
        // 同盟20: 敵勢力101..=140（全員参戦）
        for fid in 101..=140_i64 {
            sqlx::query(
                "INSERT INTO alliance_members(id, season_id, alliance_id, faction_id) VALUES (?, 1, 20, ?)",
            )
            .bind(200 + fid)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        }

        // 戦争1: 勢力1,2(現行seat), 勢力3(旧seat=999) vs 敵101..=140
        sqlx::query(
            "INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
             VALUES (1, 1, 'F1', 101, 1, 1), (1, 2, 'F2', 102, 1, 1), (1, 3, 'F3', 999, 1, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        for enemy in 101..=140_i64 {
            sqlx::query(
                "INSERT INTO war_members(war_id, fid, name, seat, attacking, joined)
                 VALUES (1, ?, 'E', ?, 0, 1)",
            )
            .bind(enemy)
            .bind(200 + enemy)
            .execute(&pool)
            .await
            .unwrap();
            // 勢力1・3は全敵と交戦、勢力2は偶数IDの敵のみ交戦
            sqlx::query(
                "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
                 VALUES (1, 1, ?, '', 1), (1, 3, ?, '', 1)",
            )
            .bind(enemy)
            .bind(enemy)
            .execute(&pool)
            .await
            .unwrap();
            if enemy % 2 == 0 {
                sqlx::query(
                    "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
                     VALUES (1, 2, ?, '', 1)",
                )
                .bind(enemy)
                .execute(&pool)
                .await
                .unwrap();
            }
        }

        let sup1 = for_faction(&pool, 1, 1).await.unwrap();
        let loaded = load(&pool, 1, &HashSet::new()).await.unwrap();
        let expected: HashMap<(u16, u16), Vec<u16>> = loaded
            .into_iter()
            .filter(|((fid, enemy), _)| *fid == 1 && *enemy != 0)
            .map(|(k, v)| {
                let mut sorted = v.to_vec();
                sorted.sort_unstable();
                (k, sorted)
            })
            .collect();

        assert_eq!(sup1.len(), 20);
        assert_eq!(sup1.len(), expected.len());
        for (k, v) in sup1 {
            let mut sorted = v.to_vec();
            sorted.sort_unstable();
            assert_eq!(sorted, vec![1, 2]);
            assert_eq!(expected.get(&k), Some(&sorted));
        }
    }

    #[tokio::test]
    async fn extinct_factions_are_excluded_from_active_enemies_and_support() {
        let pool = setup_pool().await;
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, is_extinct) VALUES
             (1, 1, 'F1', 1, 1, '', 0),
             (2, 1, 'F2', 2, 2, '', 0),
             (3, 1, 'F3', 3, 3, '', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, war_id, started_at) VALUES
             (1, 1, 2, 1, ''),
             (1, 1, 3, 2, '')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let extinct = crate::db::wars::load_extinct_faction_ids(&pool, 1).await.unwrap();
        assert!(extinct.contains(&3));
        assert!(!extinct.contains(&1));
        assert!(!extinct.contains(&2));

        let enemies_1 = crate::db::wars::load_active_enemy_fids(&pool, 1, 1).await.unwrap();
        assert_eq!(enemies_1, [2u16].into_iter().collect());

        let enemies_3 = crate::db::wars::load_active_enemy_fids(&pool, 1, 3).await.unwrap();
        assert!(enemies_3.is_empty());

        let by_owner = crate::db::wars::load_active_enemies_by_owners(&pool, 1, &[1, 3])
            .await
            .unwrap();
        assert_eq!(by_owner.get(&1), Some(&[2u16].into_iter().collect()));
        assert_eq!(by_owner.get(&3), Some(&HashSet::new()));
    }

    #[tokio::test]
    async fn protectorate_support_matches_across_for_action_load_and_for_faction() {
        let pool = setup_pool().await;
        // 勢力1(宗主国), 勢力2(保護国), 勢力3(攻撃側)
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES
             (1, 1, '宗主', 1, 1, '2026'),
             (2, 1, '保護', 2, 2, '2026'),
             (3, 1, '敵国', 3, 3, '2026')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let pr_id: i64 = sqlx::query_scalar(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 1, 2, '2026') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        // 空き地支援 (target=0) で宗主国・保護国が互いに支援対象になる
        assert_eq!(for_action(&pool, 1, 1, 0).await.unwrap(), Some(vec![1, 2]));
        assert_eq!(for_action(&pool, 1, 2, 0).await.unwrap(), Some(vec![1, 2]));
        assert_eq!(for_action(&pool, 1, 3, 0).await.unwrap(), None);

        // 敵国3が保護国2へ宣戦 → 宗主国1が自動参戦 (protectorate_id=pr_id)
        let mut conn = pool.acquire().await.unwrap();
        let war_id = crate::db::wars::declare_at_tick(&mut conn, 1, 3, 2, "2026", 1)
            .await
            .unwrap();
        drop(conn);
        let stored_pr_id: Option<i64> = sqlx::query_scalar(
            "SELECT protectorate_id FROM war_members WHERE war_id=? AND fid=1",
        )
        .bind(war_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored_pr_id, Some(pr_id));

        // 対敵支援 (target=3) で for_action / load / for_faction が一致する
        assert_eq!(for_action(&pool, 1, 1, 3).await.unwrap(), Some(vec![1, 2]));
        assert_eq!(for_action(&pool, 1, 2, 3).await.unwrap(), Some(vec![1, 2]));
        let loaded = load(&pool, 1, &HashSet::new()).await.unwrap();
        assert_eq!(loaded.get(&(1, 3)).map(|v| v.to_vec()), Some(vec![1, 2]));
        assert_eq!(loaded.get(&(2, 3)).map(|v| v.to_vec()), Some(vec![1, 2]));
        let ff1 = for_faction(&pool, 1, 1).await.unwrap();
        let ff2 = for_faction(&pool, 1, 2).await.unwrap();
        assert_eq!(ff1.get(&(1, 3)).map(|v| v.to_vec()), Some(vec![1, 2]));
        assert_eq!(ff2.get(&(2, 3)).map(|v| v.to_vec()), Some(vec![1, 2]));

        // 保護関係を解除すると、旧戦争の支援も無効化される
        sqlx::query("DELETE FROM protectorates WHERE id=?")
            .bind(pr_id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(for_action(&pool, 1, 1, 3).await.unwrap(), None);
        assert_eq!(for_action(&pool, 1, 2, 3).await.unwrap(), None);
        assert!(for_faction(&pool, 1, 1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn for_faction_and_enemies_matches_load_across_leave_truce_unprotect_and_large_noise() {
        let pool = setup_pool().await;
        for fid in 1..=5_i64 {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (?, 1, ?, ?, ?, '2026')",
            )
            .bind(fid)
            .bind(format!("F{fid}"))
            .bind(fid)
            .bind(fid)
            .execute(&pool)
            .await
            .unwrap();
        }
        // 同盟10: 対象(1), 味方(2) / 同盟20: 敵(3), 敵(4) / 保護国: 宗主(3)-保護(5)
        sqlx::query(
            "INSERT INTO alliances(id, season_id, name, color_id) VALUES (10, 1, 'DEF', 1), (20, 1, 'ATK', 2)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO alliance_members(id, season_id, alliance_id, faction_id)
             VALUES (101, 1, 10, 1), (102, 1, 10, 2), (203, 1, 20, 3), (204, 1, 20, 4)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let pr_id: i64 = sqlx::query_scalar(
            "INSERT INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (1, 3, 5, '2026') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        // 戦役1: 敵(3,4,5) vs 対象(1,2)
        sqlx::query(
            "INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id)
             VALUES (1, 1, 3, '', 1), (1, 1, 4, '', 1), (1, 1, 5, '', 1),
                    (1, 2, 3, '', 1), (1, 2, 4, '', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO war_members(war_id, fid, name, seat, protectorate_id, attacking, joined)
             VALUES (1, 1, 'F1', 101, NULL, 0, 1),
                    (1, 2, 'F2', 102, NULL, 0, 1),
                    (1, 3, 'F3', 203, ?, 1, 1),
                    (1, 4, 'F4', 204, NULL, 1, 1),
                    (1, 5, 'F5', NULL, NULL, 1, 1)",
        )
        .bind(pr_id)
        .execute(&pool)
        .await
        .unwrap();

        // 無関係な大同盟(99)と戦役(99)を大量追加しても、fid=1 の照会結果に混入しない
        sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (99, 1, 'NOISE', 9)")
            .execute(&pool)
            .await
            .unwrap();
        for fid in 100..=140_i64 {
            sqlx::query("INSERT INTO alliance_members(id, season_id, alliance_id, faction_id) VALUES (?, 1, 99, ?)")
                .bind(1000 + fid)
                .bind(fid)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO war_members(war_id, fid, name, seat, attacking, joined) VALUES (99, ?, 'N', ?, 1, 1)")
                .bind(fid)
                .bind(1000 + fid)
                .execute(&pool)
                .await
                .unwrap();
            if fid > 100 {
                sqlx::query("INSERT INTO diplomacy_wars(season_id, faction_a, faction_b, started_at, war_id) VALUES (1, 100, ?, '', 99)")
                    .bind(fid)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }

        let assert_equiv = |scoped: Support, full: Support| {
            let expected: HashMap<(u16, u16), Vec<u16>> = full
                .into_iter()
                .filter(|((owner, enemy), _)| (*owner == 1 && *enemy != 0) || *enemy == 1)
                .map(|(k, v)| {
                    let mut s = v.to_vec();
                    s.sort_unstable();
                    (k, s)
                })
                .collect();
            let actual: HashMap<(u16, u16), Vec<u16>> = scoped
                .into_iter()
                .map(|(k, v)| {
                    let mut s = v.to_vec();
                    s.sort_unstable();
                    (k, s)
                })
                .collect();
            assert_eq!(actual, expected);
        };

        // 初期状態: (1,3)=(1,4)=[1,2], (3,1)=[3,4,5], (4,1)=[3,4], (5,1)=[3,5]
        let s0 = for_faction_and_enemies(&pool, 1, 1).await.unwrap();
        let l0 = load(&pool, 1, &HashSet::new()).await.unwrap();
        assert_eq!(s0.get(&(3, 1)).map(|v| v.to_vec()), Some(vec![3, 4, 5]));
        assert_eq!(s0.get(&(4, 1)).map(|v| v.to_vec()), Some(vec![3, 4]));
        assert_eq!(s0.get(&(5, 1)).map(|v| v.to_vec()), Some(vec![3, 5]));
        assert_equiv(s0, l0);

        // 敵4の脱退
        sqlx::query("DELETE FROM alliance_members WHERE season_id=1 AND faction_id=4")
            .execute(&pool)
            .await
            .unwrap();
        let s1 = for_faction_and_enemies(&pool, 1, 1).await.unwrap();
        let l1 = load(&pool, 1, &HashSet::new()).await.unwrap();
        assert_eq!(s1.get(&(3, 1)).map(|v| v.to_vec()), Some(vec![3, 5]));
        assert!(!s1.contains_key(&(4, 1)));
        assert_equiv(s1, l1);

        // 保護解除(3-5)
        sqlx::query("DELETE FROM protectorates WHERE id=?")
            .bind(pr_id)
            .execute(&pool)
            .await
            .unwrap();
        let s2 = for_faction_and_enemies(&pool, 1, 1).await.unwrap();
        let l2 = load(&pool, 1, &HashSet::new()).await.unwrap();
        assert!(!s2.contains_key(&(3, 1)));
        assert!(!s2.contains_key(&(5, 1)));
        assert_equiv(s2, l2);

        // 味方2の停戦（対敵3のみ）
        sqlx::query("DELETE FROM diplomacy_wars WHERE season_id=1 AND faction_a=2 AND faction_b=3")
            .execute(&pool)
            .await
            .unwrap();
        let s3 = for_faction_and_enemies(&pool, 1, 1).await.unwrap();
        let l3 = load(&pool, 1, &HashSet::new()).await.unwrap();
        assert!(!s3.contains_key(&(1, 3)));
        assert_eq!(s3.get(&(1, 4)).map(|v| v.to_vec()), Some(vec![1, 2]));
        assert_equiv(s3, l3);
    }
}

/// 交戦開始で両陣営の共同港資格が変わる。手動参戦と不可侵満了の双方に適用する。
pub(crate) fn include_join_owners(
    owners: &mut std::collections::HashSet<u16>, support: &Support, a: u16, b: u16,
) {
    for pair in [(a, b), (b, a)] {
        owners.insert(pair.0);
        if let Some(allies) = support.get(&pair) {
            owners.extend(allies.iter().copied());
        }
    }
}

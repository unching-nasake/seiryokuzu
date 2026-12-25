use sqlx::SqliteConnection;
use std::collections::{BTreeMap, BTreeSet};

// 同盟加入時に現在の宣戦国・被侵略国の所属をそれぞれ照合する。
// 同じ親の一部だけが別の戦争に一致する場合は、親を分割・連鎖統合しない。
pub(crate) async fn merge_related(
    db: &mut SqliteConnection,
    season: i64,
    at: Option<&str>,
    alliance: Option<i64>,
) -> Result<(), sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, i64, i64, i64)>(
        "SELECT c.id,coalesce(g.parent,c.id),coalesce(-a.alliance_id,c.origin),
                coalesce(-d.alliance_id,c.target)
         FROM campaigns c LEFT JOIN campaign_groups g ON g.war_id=c.id
         LEFT JOIN alliance_members a ON a.season_id=c.season_id AND a.faction_id=c.origin
         LEFT JOIN alliance_members d ON d.season_id=c.season_id AND d.faction_id=c.target
         WHERE c.season_id=? AND c.origin IS NOT NULL AND c.target IS NOT NULL
           AND EXISTS(SELECT 1 FROM diplomacy_wars WHERE war_id=c.id) ORDER BY c.id",
    )
    .bind(season)
    .fetch_all(&mut *db)
    .await?;
    let mut sides = BTreeMap::new();
    let mut mixed = BTreeSet::new();
    for &(_, parent, a, d) in &rows {
        if *sides.entry(parent).or_insert((a, d)) != (a, d) {
            mixed.insert(parent);
        }
    }
    let mut matches = BTreeMap::<_, Vec<i64>>::new();
    for (parent, (a, d)) in sides {
        if a != d
            && (a < 0 || d < 0)
            && !mixed.contains(&parent)
            && alliance.is_none_or(|id| a == -id || d == -id)
        {
            matches.entry((a, d)).or_default().push(parent);
        }
    }
    for ((a, d), parents) in matches {
        if parents.len() < 2 {
            continue;
        }
        let ids = serde_json::json!(parents).to_string();
        // 将来の参戦候補・先に終戦した国を含め、両側に同じ国が現れる統合は禁止。
        let conflict: bool = sqlx::query_scalar(
            "WITH roster AS (
               SELECT fid,attacking FROM war_members WHERE war_id IN (
                 SELECT value FROM json_each(?1) UNION SELECT war_id FROM campaign_groups
                 WHERE parent IN (SELECT value FROM json_each(?1)))
               UNION ALL SELECT json_extract(j.value,'$.id'),json_extract(j.value,'$.attacking')
               FROM campaign_groups g,json_each(json_extract(g.archived,'$.members')) j
               WHERE g.parent IN (SELECT value FROM json_each(?1))
             ) SELECT EXISTS(SELECT 1 FROM roster GROUP BY fid HAVING min(attacking)<>max(attacking))",
        ).bind(&ids).fetch_one(&mut *db).await?;
        if conflict {
            continue;
        }
        let parent = parents[0];
        for &old in &parents {
            sqlx::query(
                "INSERT OR IGNORE INTO campaign_groups(war_id,season_id,parent)
                SELECT id,season_id,id FROM campaigns WHERE id=?",
            )
            .bind(old)
            .execute(&mut *db)
            .await?;
            if old != parent {
                sqlx::query("UPDATE campaign_history SET war_id=? WHERE war_id=?")
                    .bind(-parent)
                    .bind(-old)
                    .execute(&mut *db)
                    .await?;
            }
        }
        sqlx::query(
            "UPDATE campaign_groups SET parent=?1,
            attack_name=coalesce((SELECT name FROM alliances WHERE id=-?2),attack_name),
            defense_name=coalesce((SELECT name FROM alliances WHERE id=-?3),defense_name)
            WHERE parent IN (SELECT value FROM json_each(?4))",
        )
        .bind(parent)
        .bind(a)
        .bind(d)
        .bind(ids)
        .execute(&mut *db)
        .await?;
        record(db, parent, at, &[], Some((a, d))).await?;
    }
    Ok(())
}

// 親の履歴だけを負のIDで区別する。外交操作は常に正の元戦争IDを使う。
pub(super) async fn record(
    db: &mut SqliteConnection,
    parent: i64,
    at: Option<&str>,
    entrants: &[i64],
    merged: Option<(i64, i64)>,
) -> Result<(), sqlx::Error> {
    let (old_a, old_d) = sqlx::query_as::<_, (i64,i64)>(
        "SELECT attack_key,defense_key FROM campaign_history WHERE war_id=-? ORDER BY id DESC LIMIT 1",
    ).bind(parent).fetch_optional(&mut *db).await?.unwrap_or((0,0));
    // 同盟参戦で昇格した呼称は、離脱・停戦でも維持する。
    let (season,a,d,attack_count,defense_count) = sqlx::query_as::<_,(i64,i64,i64,i64,i64)>(
        "WITH active AS (
            SELECT faction_a fid FROM diplomacy_wars w JOIN campaign_groups g ON w.war_id=g.war_id WHERE g.parent=?1
            UNION SELECT faction_b FROM diplomacy_wars w JOIN campaign_groups g ON w.war_id=g.war_id WHERE g.parent=?1
         )
         SELECT min(c.season_id),min(c.origin),min(c.target),
             count(DISTINCT CASE WHEN m.attacking THEN m.fid END),
             count(DISTINCT CASE WHEN NOT m.attacking THEN m.fid END)
         FROM campaign_groups g JOIN campaigns c ON c.id=g.war_id
         JOIN war_members m ON m.war_id=c.id JOIN active ON active.fid=m.fid WHERE g.parent=?1",
    ).bind(parent).fetch_one(&mut *db).await?;
    let keys = if let Some((left, right)) = merged {
        (
            if attack_count > 1 {
                left
            } else if old_a < 0 {
                old_a
            } else {
                a
            },
            if defense_count > 1 {
                right
            } else if old_d < 0 {
                old_d
            } else {
                d
            },
        )
    } else {
        let (left,right) = sqlx::query_as::<_, (Option<i64>,Option<i64>)>(
            "SELECT -a.alliance_id,-d.alliance_id FROM campaign_groups g JOIN campaigns c ON c.id=g.war_id
             LEFT JOIN alliance_members a ON a.faction_id=c.origin AND a.season_id=g.season_id
             LEFT JOIN alliance_members d ON d.faction_id=c.target AND d.season_id=g.season_id
             WHERE g.parent=? ORDER BY g.war_id LIMIT 1",
        ).bind(parent).fetch_one(&mut *db).await?;
        (
            if old_a > 0 && attack_count > 1 {
                left.unwrap_or(old_a)
            } else {
                old_a
            },
            if old_d > 0 && defense_count > 1 {
                right.unwrap_or(old_d)
            } else {
                old_d
            },
        )
    };
    let previous = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT coalesce(min(CASE WHEN attack_key=?2 AND defense_key=?3 THEN round END),0),
                coalesce(max(peak),0),coalesce(min(nullif(world,0)),0)
         FROM campaign_history WHERE war_id=-?1 OR war_id IN
              (SELECT war_id FROM campaign_groups WHERE parent=?1)",
    )
    .bind(parent)
    .bind(keys.0)
    .bind(keys.1)
    .fetch_one(&mut *db)
    .await?;
    super::save_event(
        db,
        season,
        -parent,
        at,
        entrants,
        keys,
        previous,
        attack_count + defense_count,
    )
    .await
}

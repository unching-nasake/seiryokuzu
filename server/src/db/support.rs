use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub type Support = HashMap<(u16, u16), Arc<[u16]>>;

// 手動操作では対象との交戦記録を先に絞り、同じ戦争の加盟記録だけを調べる。
pub async fn for_action(
    pool: &SqlitePool,
    season: i64,
    actor: u16,
    target: u16,
) -> Result<Option<Vec<u16>>, sqlx::Error> {
    let ids = if target == 0 {
        sqlx::query_scalar::<_, u16>(
            "SELECT faction_id FROM alliance_members WHERE alliance_id=(
                SELECT alliance_id FROM alliance_members WHERE season_id=? AND faction_id=?)",
        )
        .bind(season)
        .bind(actor)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_scalar::<_, u16>(
            "SELECT p.fid
            FROM diplomacy_wars w JOIN war_members p ON p.war_id=w.war_id
            JOIN alliance_members m ON p.seat=m.id
            JOIN diplomacy_wars t ON t.season_id=?1 AND t.faction_a=min(p.fid,?3) AND t.faction_b=max(p.fid,?3) AND t.war_id=w.war_id
            WHERE w.season_id=?1 AND w.faction_a=min(?2,?3) AND w.faction_b=max(?2,?3)
            AND m.alliance_id=(SELECT alliance_id FROM alliance_members WHERE faction_id=?2 AND season_id=?1)",
        )
        .bind(season)
        .bind(actor)
        .bind(target)
        .fetch_all(pool)
        .await?
    };
    // 自勢力が脱退・再加盟した場合も旧戦争では支援を受けられない。
    Ok((ids.len() > 1 && ids.contains(&actor)).then_some(ids))
}

pub async fn load(
    pool: &SqlitePool,
    season: i64,
    excluded: &HashSet<u16>,
) -> Result<Support, sqlx::Error> {
    let members = sqlx::query_as::<_, (u16, i64)>(
        "SELECT faction_id,alliance_id FROM alliance_members WHERE season_id=?",
    )
    .bind(season)
    .fetch_all(pool)
    .await?;
    let mut groups: HashMap<(i64, i64, u16), Vec<u16>> = HashMap::new();
    for &(id, a) in &members {
        if !excluded.contains(&id) {
            groups.entry((a, 0, 0)).or_default().push(id);
        }
    }
    if members.len() > 1 {
        // 交戦ペアから両当事国の加盟記録を引く順番に固定する。
        let rows = sqlx::query_as::<_, (i64, i64, u16, u16)>(
            "SELECT m.alliance_id,p.war_id,p.fid,
            CASE WHEN w.faction_a=p.fid THEN w.faction_b ELSE w.faction_a END enemy
            FROM diplomacy_wars w CROSS JOIN war_members p ON p.war_id=w.war_id AND p.fid IN(w.faction_a,w.faction_b)
            JOIN alliance_members m ON p.seat=m.id WHERE w.season_id=?1",
        )
        .bind(season)
        .fetch_all(pool)
        .await?;
        for (a, war, id, enemy) in rows {
            if !excluded.contains(&id) && !excluded.contains(&enemy) {
                groups.entry((a, war, enemy)).or_default().push(id);
            }
        }
    }
    let mut result = Support::new();
    for ((_, _, enemy), ids) in groups {
        if ids.len() < 2 {
            continue;
        }
        let ids: Arc<[u16]> = ids.into();
        for &id in ids.iter() {
            result.insert((id, enemy), Arc::clone(&ids));
        }
    }
    Ok(result)
}

/// 指定勢力が受ける対敵参戦同盟マップ `(fid, enemy) -> 参戦同盟勢力ID一覧` を取得する
pub async fn for_faction(
    pool: &SqlitePool,
    season: i64,
    fid: u16,
) -> Result<Support, sqlx::Error> {
    if fid == 0 {
        return Ok(Support::new());
    }
    // 対象勢力の現在の加盟席から戦争ごとの参戦同盟員を先に確定させ、
    // 交戦相手ごとの全参戦メンバー走査や未参戦同盟員の再走査を避ける。
    // 解散待ち (is_extinct != 0) の自勢力・同盟員・交戦相手は支援計算から除外する。
    let rows = sqlx::query_as::<_, (i64, u16, u16)>(
        "WITH war_allies AS MATERIALIZED (
            SELECT my_p.war_id, p.fid
            FROM alliance_members my_m
            CROSS JOIN war_members my_p ON my_p.seat=my_m.id AND my_p.fid=?2
            CROSS JOIN alliance_members m ON m.alliance_id=my_m.alliance_id
            CROSS JOIN war_members p ON p.war_id=my_p.war_id AND p.fid=m.faction_id AND p.seat=m.id
            WHERE my_m.season_id=?1 AND my_m.faction_id=?2
              AND NOT EXISTS (
                  SELECT 1 FROM factions af
                  WHERE af.season_id=?1 AND af.id=m.faction_id AND af.is_extinct != 0
              )
        )
        SELECT w.war_id, a.fid,
        CASE WHEN w.faction_a=?2 THEN w.faction_b ELSE w.faction_a END enemy
        FROM alliance_members my_m
        CROSS JOIN war_members my_p ON my_p.seat=my_m.id AND my_p.fid=?2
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

    let mut groups: HashMap<(i64, u16), Vec<u16>> = HashMap::new();
    for (war, id, enemy) in rows {
        groups.entry((war, enemy)).or_default().push(id);
    }

    let mut result = Support::new();
    for ((_, enemy), ids) in groups {
        // 自勢力が脱退・再加盟した場合も旧戦争では支援を受けられない
        if ids.len() < 2 || !ids.contains(&fid) {
            continue;
        }
        result.insert((fid, enemy), ids.into());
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
}

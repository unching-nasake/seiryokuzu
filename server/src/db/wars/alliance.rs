use sqlx::SqliteConnection;

// 交戦が続く陣営だけを補う。離脱で失効した席や、一括停戦済みの個別戦は復活させない。
pub(crate) async fn sync_alliance(
    db: &mut SqliteConnection,
    season: i64,
    alliance: Option<i64>,
    now: &str,
    tick: i64,
) -> Result<(bool, Vec<i64>), sqlx::Error> {
    sync_scope(db, season, alliance, None, now, tick).await
}

// 参戦・待機満了では、今回有効になった席の戦役と同盟だけを再照合する。
pub(super) async fn sync_front(
    db: &mut SqliteConnection, season: i64, war: i64, fid: i64, now: &str, tick: i64,
) -> Result<(), sqlx::Error> {
    let aid: Option<i64> = sqlx::query_scalar(
        "SELECT alliance_id FROM war_roster WHERE war_id=? AND fid=? AND alliance_id IS NOT NULL",
    ).bind(war).bind(fid).fetch_optional(&mut *db).await?;
    if let Some(id) = aid {
        sync_scope(db, season, Some(id), Some(war), now, tick).await?;
    }
    Ok(())
}

async fn sync_scope(
    db: &mut SqliteConnection, season: i64, alliance: Option<i64>, war: Option<i64>,
    now: &str, tick: i64,
) -> Result<(bool, Vec<i64>), sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, i64, bool, i64, String, String, Option<i64>, Option<i64>, Option<i64>)>(
        "SELECT DISTINCT r.war_id, f.id, r.attacking, m.id, f.name, a.name, r.protectorate_id,
                CASE WHEN r.protectorate_id IS NOT NULL THEN r.fid END,
                CASE WHEN r.protectorate_id IS NOT NULL THEN r.seat END
         FROM campaigns c
         JOIN war_roster r ON r.war_id=c.id AND r.joined AND r.alive
         JOIN factions owner ON owner.season_id=c.season_id AND owner.id=r.fid AND NOT owner.is_extinct
         JOIN alliance_members src ON src.season_id=c.season_id AND src.faction_id=r.fid
           AND (r.seat=src.id OR r.seat IS NULL)
         JOIN alliances a ON a.id=src.alliance_id AND a.season_id=c.season_id
         JOIN alliance_members m ON m.alliance_id=a.id AND m.season_id=c.season_id
         JOIN factions f ON f.id=m.faction_id AND f.season_id=c.season_id AND NOT f.is_extinct
         WHERE c.season_id=?1 AND (?2 IS NULL OR a.id=?2) AND c.id IN (SELECT ?3 WHERE ?3 IS NOT NULL UNION ALL SELECT id FROM campaigns WHERE ?3 IS NULL AND season_id=?1)
           AND r.defense_protectorate_id IS NULL
           AND (r.protectorate_id IS NULL OR (r.protectorate_active AND r.seat=src.id AND NOT r.attacking
             AND EXISTS(SELECT 1 FROM protectorates pr WHERE pr.id=r.protectorate_id
               AND pr.suzerain_faction_id=r.fid AND pr.protectorate_faction_id=c.target)))
           AND EXISTS(SELECT 1 FROM diplomacy_wars w JOIN war_roster enemy ON enemy.war_id=w.war_id
             AND enemy.fid IN (w.faction_a,w.faction_b) AND enemy.attacking!=r.attacking
             WHERE w.war_id=c.id AND r.fid IN (w.faction_a,w.faction_b)
               AND enemy.representative IS NOT NULL AND enemy.alive)
           AND NOT EXISTS(SELECT 1 FROM closed_opponents x WHERE x.war_id=c.id AND x.fid=f.id)
           AND NOT EXISTS(SELECT 1 FROM war_members old WHERE old.war_id=c.id AND old.fid=f.id)
           AND NOT EXISTS(SELECT 1 FROM campaign_groups g JOIN campaign_groups other ON other.parent=g.parent
             JOIN war_members opposite ON opposite.war_id=other.war_id
             WHERE g.war_id=c.id AND opposite.fid=f.id AND opposite.attacking!=r.attacking)
           AND NOT EXISTS(SELECT 1 FROM campaign_groups g JOIN campaign_groups other ON other.parent=g.parent
             JOIN json_each(json_extract(other.archived,'$.members')) j
             WHERE g.war_id=c.id AND j.value->>'$.id'=f.id AND j.value->>'$.attacking'!=r.attacking)
         ORDER BY r.war_id, r.attacking DESC, f.id",
    ).bind(season).bind(alliance).bind(war).fetch_all(&mut *db).await?;
    let mut changed = false;
    let mut broken = Vec::new();
    for (war, fid, attacking, seat, name, alliance_name, relation, suzerain, source_seat) in rows {
        // 開戦後に同盟を結成した場合だけ、未設定の陣営名を補う。
        sqlx::query("UPDATE campaigns SET
            attack_name=CASE WHEN ?2 THEN coalesce(attack_name,?3) ELSE attack_name END,
            defense_name=CASE WHEN NOT ?2 THEN coalesce(defense_name,?3) ELSE defense_name END
            WHERE id=?1 AND ?4 IS NULL")
            .bind(war).bind(attacking).bind(alliance_name).bind(relation).execute(&mut *db).await?;
        sqlx::query("INSERT INTO war_members(war_id,fid,name,seat,attacking,joined,
                       defense_protectorate_id,defense_suzerain_fid,defense_suzerain_seat)
                     VALUES(?1,?2,?3,?4,?5,0,?6,?7,?8)")
            .bind(war).bind(fid).bind(name).bind(seat).bind(attacking)
            .bind(relation).bind(suzerain).bind(source_seat).execute(&mut *db).await?;
        // 先に戦線を離れた相手との交戦を、後発の同盟員が再開しないようにする。
        sqlx::query("INSERT OR IGNORE INTO closed_opponents(war_id,fid,opponent)
            SELECT ?1,?2,d.fid FROM war_members d
            WHERE d.war_id=?1 AND d.attacking!=?3 AND d.joined
              AND NOT EXISTS(
                SELECT 1 FROM war_roster src
                JOIN alliance_members am ON am.faction_id=src.fid AND (src.seat IS NULL OR src.seat=am.id)
                JOIN alliance_members me ON me.id=?4 AND me.alliance_id=am.alliance_id AND me.season_id=am.season_id
                WHERE src.war_id=?1 AND src.attacking=?3 AND src.joined AND src.alive
                  AND (EXISTS(SELECT 1 FROM diplomacy_wars w WHERE w.war_id=?1
                       AND w.faction_a=min(src.fid,d.fid) AND w.faction_b=max(src.fid,d.fid))
                    OR EXISTS(SELECT 1 FROM war_wait t WHERE t.war_id=?1
                       AND (t.attacker,t.defender) IN ((src.fid,d.fid),(d.fid,src.fid)))))")
            .bind(war).bind(fid).bind(attacking).bind(seat).execute(&mut *db).await?;
        // 現役の相手・失効席・同盟内の敵を、通常の任意参戦と同じ条件で照合する。
        if !super::has_invitation(&mut *db, season, fid, Some(war), None).await? {
            sqlx::query("DELETE FROM closed_opponents WHERE war_id=? AND fid=?")
                .bind(war).bind(fid).execute(&mut *db).await?;
            sqlx::query("DELETE FROM war_members WHERE war_id=? AND fid=? AND NOT joined")
                .bind(war).bind(fid).execute(&mut *db).await?;
            continue;
        }
        if !attacking && relation.is_none() {
            let (started, ids) = super::enter_war(db, season, war, fid, now, tick, true).await?;
            changed |= started;
            broken.extend(ids);
        }
    }
    Ok((changed, broken))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::wars;

    #[tokio::test]
    async fn late_ally_suzerain_invitation_requires_original_relation_and_seat() {
        for release in [true,false] {
            let pool = crate::db::init_memory_db().await.unwrap();
            let mut db = pool.acquire().await.unwrap();
            for sql in [
                "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1)",
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
                 SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4,5]')",
                "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,1,5)",
                "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')",
            ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
            let war = wars::declare(&mut db,1,1,2,"2026").await.unwrap();
            sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)")
                .execute(&mut *db).await.unwrap();
            assert!(!sync_alliance(&mut db,1,Some(1),"2027",1).await.unwrap().0);
            assert!(wars::has_invitation(&mut *db,1,4,Some(war),Some(1)).await.unwrap());
            if release {
                sqlx::query("DELETE FROM protectorates").execute(&mut *db).await.unwrap();
                assert!(wars::has_invitation(&mut *db,1,5,Some(war),Some(1)).await.unwrap());
            } else {
                sqlx::query("DELETE FROM alliance_members WHERE faction_id=3").execute(&mut *db).await.unwrap();
                sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3)").execute(&mut *db).await.unwrap();
            }
            assert!(!wars::join_invited(&mut db,1,war,4,"2028").await.unwrap());
        }
    }

    #[tokio::test]
    async fn late_ally_order_does_not_change_attack_invitation() {
        for early in [true,false] {
            let pool = crate::db::init_memory_db().await.unwrap();
            let mut db = pool.acquire().await.unwrap();
            for sql in [
                "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1)",
                "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
                 SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4]')",
                "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,3)",
            ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
            let war = wars::declare(&mut db,1,1,2,"2026").await.unwrap();
            sqlx::query("DELETE FROM alliance_members WHERE faction_id=1").execute(&mut *db).await.unwrap();
            for before in [true,false] {
                if early == before {
                    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,4)")
                        .execute(&mut *db).await.unwrap();
                    sync_alliance(&mut db,1,Some(1),"2027",1).await.unwrap();
                }
                if before { assert!(wars::join_invited(&mut db,1,war,3,"2027").await.unwrap()); }
            }
            assert!(wars::has_invitation(&mut *db,1,4,Some(war),Some(2)).await.unwrap());
            assert_eq!(wars::preview_join_opponents(&mut db,1,war,4).await.unwrap(),(vec![2],vec![]));
        }
    }

    #[tokio::test]
    async fn late_ally_ignores_expired_enemy_seat() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1),(2,1,'Y',2)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4]')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,2,2),(1,2,3)",
        ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
        let war = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        for sql in [
            "DELETE FROM alliance_members WHERE faction_id=3",
            "DELETE FROM diplomacy_wars WHERE faction_b=3",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,3),(1,1,4)",
        ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
        sync_alliance(&mut db, 1, Some(1), "2027", 1).await.unwrap();
        assert!(wars::has_invitation(&mut *db, 1, 4, Some(war), Some(2)).await.unwrap());
        assert!(!wars::has_invitation(&mut *db, 1, 4, Some(war), Some(3)).await.unwrap());
        assert!(wars::join_invited(&mut db, 1, war, 4, "2027").await.unwrap());
        assert!(!wars::load_pairs(&mut *db, 1).await.unwrap().contains(&(3,4)));
    }

    #[tokio::test]
    async fn late_ally_does_not_reopen_ex_member_front() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4,5,6]')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,4),(1,1,6)",
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')",
        ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
        let war = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        assert!(wars::join_invited(&mut db, 1, war, 4, "2026").await.unwrap());
        for sql in [
            "DELETE FROM alliance_members WHERE faction_id=4",
            "DELETE FROM diplomacy_wars WHERE faction_a=1 AND faction_b=3",
            "INSERT OR IGNORE INTO closed_opponents VALUES(1,6,3)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,5)",
        ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
        sync_alliance(&mut db, 1, Some(1), "2027", 1).await.unwrap();
        for fid in [5,6] {
            assert_eq!(wars::preview_join_opponents(&mut db, 1, war, fid).await.unwrap(), (vec![2],vec![]));
        }
        assert!(wars::join_invited(&mut db, 1, war, 5, "2027").await.unwrap());
        let pairs = wars::load_pairs(&mut *db, 1).await.unwrap();
        assert!(pairs.contains(&(2,5)) && pairs.contains(&(3,4)) && !pairs.contains(&(3,5)));
    }

    #[tokio::test]
    async fn late_allies_choose_attack_and_automatically_defend_once() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'A',1),(2,1,'B',2)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4,5,6]')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,2,2)",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        for sql in [
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id)
             VALUES(1,1,3),(1,2,4),(1,2,5),(1,2,6)",
            "UPDATE factions SET protection_remaining_ticks=5 WHERE id IN (3,4,5)",
            "UPDATE factions SET is_extinct=1 WHERE id=6",
            "INSERT INTO diplomacy_truces VALUES(1,1,5,1,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        assert!(!sync_alliance(&mut db, 1, Some(1), "2027", 1).await.unwrap().0);
        assert!(wars::has_invitation(&mut *db, 1, 3, Some(war), Some(2)).await.unwrap());
        assert_eq!(sync_alliance(&mut db, 1, Some(2), "2027", 1).await.unwrap(),(true, vec![4]));
        assert!(!sync_alliance(&mut db, 1, None, "2028", 2).await.unwrap().0);
        let list = wars::list(&mut *db, 1).await.unwrap();
        let members = list[0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 5);
        assert!(members.iter().any(|m| m["id"] == 3 && m["joined"] == 0));
        assert!(members.iter().any(|m| m["id"] == 4 && m["joined"] == 1));
        assert_eq!(list[0]["waiting"], serde_json::json!([[1,5]]));
        assert_eq!(list[0]["history"].as_array().unwrap().len(), 2);
        assert_eq!(wars::load_pairs(&mut *db, 1).await.unwrap().len(), 2);
        assert!(wars::join_invited(&mut db, 1, war, 3, "2028").await.unwrap());
        assert_eq!(wars::load_pairs(&mut *db, 1).await.unwrap().len(), 5);
        sqlx::query("DELETE FROM diplomacy_truces").execute(&mut *db).await.unwrap();
        assert!(wars::resume(&mut db, 1, 1, 5).await.unwrap());
        assert_eq!(wars::load_pairs(&mut *db, 1).await.unwrap().len(), 6);
    }
}

use super::{create_schema, init_memory_db, SCHEMA_VERSION};
use crate::db::{init_db, wars};
use axum::{
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use sqlx::SqlitePool;

// 共通の v40 に戻してから、各コミットの ALTER と最終ビューを適用する。
async fn legacy(pool: &SqlitePool, request: bool) {
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "DROP TRIGGER clear_peace_campaign", "DROP TRIGGER clear_peace_front",
        "DROP TRIGGER clear_peace_offer", "DROP TRIGGER clear_peace_signatures",
        "DROP TABLE peace_demands", "DROP TABLE peace_signatures",
        "ALTER TABLE alliance_cooldowns DROP COLUMN ban_ticks",
        "ALTER TABLE factions DROP COLUMN auto_ap_version",
        "ALTER TABLE factions DROP COLUMN auto_ap_reserve",
        "ALTER TABLE factions DROP COLUMN auto_ap_charge",
        "ALTER TABLE war_offers DROP COLUMN terms_json",
        "DROP VIEW war_roster",
        include_str!("../../schema/migrations/war_roster_d85112d2.sql"),
        "ALTER TABLE war_members DROP COLUMN join_requested_at_ms",
        "ALTER TABLE war_members DROP COLUMN defense_suzerain_seat",
        if request { "ALTER TABLE war_members ADD COLUMN join_requested_at_ms INTEGER" }
        else { "ALTER TABLE war_members ADD COLUMN defense_suzerain_seat INTEGER" },
        "DROP VIEW war_roster",
        if request { include_str!("../../schema/migrations/war_roster_d85112d2.sql") }
        else { include_str!("../../schema/migrations/war_roster_7c11bc8b.sql") },
        "INSERT INTO users(id,username,password_hash,faction_id,created_at) VALUES(1,'a','h',1,'x'),(3,'c','h',3,'x')",
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A',1,1,'x'),(2,1,'B',2,2,'x'),(3,1,'C',3,3,'x'),(4,1,'D',4,4,'x')",
        "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'x'),(3,3,'x')",
        "INSERT INTO alliances VALUES(1,1,'AC',1)",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id) VALUES(10,1,1,1),(11,1,1,3)",
        "INSERT INTO protectorates VALUES(8,1,1,4,'x')",
        "INSERT INTO campaigns(id,season_id,origin,target,started_at) VALUES(1,1,2,4,'x')",
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,attacker_faction_id,started_at,war_id)
         VALUES(1,1,2,2,'x',1)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined,protectorate_id,defense_protectorate_id,defense_suzerain_fid)
         VALUES(1,1,'A',10,0,1,8,NULL,NULL),(1,2,'B',NULL,1,1,NULL,NULL,NULL),(1,3,'C',11,0,0,NULL,8,1)",
        if request { "UPDATE war_members SET join_requested_at_ms=1234567890123 WHERE fid=3" }
        else { "UPDATE war_members SET defense_suzerain_seat=10 WHERE fid=3" },
        "PRAGMA user_version=41",
    ] { sqlx::query(sql).execute(&mut *tx).await.unwrap_or_else(|e| panic!("{sql}: {e}")); }
    sqlx::query("INSERT INTO sessions(token,user_id,created_at,expires_at_unix) VALUES(?,1,?,unixepoch()+3600)")
        .bind(crate::auth::hash_session_token("legacy")).bind(chrono::Utc::now().to_rfc3339())
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

async fn send(pool: &SqlitePool) -> StatusCode {
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer legacy".parse().unwrap());
    crate::api::change_campaign(
        ConnectInfo("127.0.0.1:1234".parse().unwrap()),
        State(std::sync::Arc::new(
            crate::state::AppState::migration_tick_fixture(pool.clone()),
        )),
        headers,
        Path(1),
        Json(crate::api::WarAction::RequestJoin { recipient: 3 }),
    )
    .await
    .status()
}

#[tokio::test]
async fn split_v41_reopens_and_requests_join() {
    for request in [false, true] {
        let path = std::env::temp_dir().join(format!("v41-{}.db", rand::random::<u64>()));
        let pool = init_db(&path).await.unwrap();
        legacy(&pool, request).await;
        pool.close().await;
        let mut timestamp = request.then_some(1234567890123_i64);
        for expected in [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS] {
            let pool = init_db(&path).await.unwrap();
            let row: (Option<i64>,Option<i64>,i64) = sqlx::query_as(
                "SELECT join_requested_at_ms,defense_suzerain_seat,(SELECT user_version FROM pragma_user_version)
                 FROM war_roster WHERE fid=3").fetch_one(&pool).await.unwrap();
            assert_eq!(row, (timestamp, (!request).then_some(10), SCHEMA_VERSION));
            let list = wars::list(&pool, 1).await.unwrap();
            let candidate = list[0]["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == 3)
                .unwrap();
            assert_eq!(candidate["defense_invite_active"], 1);
            assert_eq!(candidate["joined"], 0);
            assert_eq!(send(&pool).await, expected);
            let saved: i64 =
                sqlx::query_scalar("SELECT join_requested_at_ms FROM war_members WHERE fid=3")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if expected == StatusCode::OK {
                assert!(saved > 1234567890123);
                timestamp = Some(saved);
            } else {
                assert_eq!(Some(saved), timestamp);
            }
            pool.close().await;
        }
        std::fs::remove_file(path).unwrap();
    }
}

#[tokio::test]
async fn split_v41_rejects_damage_without_promotion() {
    for (request, damage) in [
        (
            true,
            "ALTER TABLE war_members DROP COLUMN join_requested_at_ms",
        ),
        (
            true,
            "ALTER TABLE war_members ADD COLUMN defense_suzerain_seat INTEGER",
        ),
        (true, "UPDATE war_members SET join_requested_at_ms='x'"),
        (true, "UPDATE war_members SET join_requested_at_ms=-1"),
        (
            false,
            "UPDATE war_members SET defense_suzerain_seat=0 WHERE fid=3",
        ),
        (
            false,
            "UPDATE war_members SET defense_suzerain_fid=NULL WHERE fid=3",
        ),
        (
            false,
            "ALTER TABLE war_members ADD COLUMN join_requested_at_ms TEXT",
        ),
        (false, "DROP VIEW live_alliance_members"),
        (
            true,
            "ALTER TABLE user_notifications DROP COLUMN proposal_id",
        ),
        (true, "PRAGMA user_version=42"),
    ] {
        let pool = init_memory_db().await.unwrap();
        legacy(&pool, request).await;
        sqlx::query(damage).execute(&pool).await.unwrap();
        let version = || sqlx::query_scalar::<_, i64>("PRAGMA user_version").fetch_one(&pool);
        let before = version().await.unwrap();
        assert!(create_schema(&pool).await.is_err(), "{damage}");
        assert_eq!(version().await.unwrap(), before);
    }
    let pool = init_memory_db().await.unwrap();
    sqlx::query("ALTER TABLE war_members DROP COLUMN join_requested_at_ms")
        .execute(&pool)
        .await
        .unwrap();
    assert!(create_schema(&pool)
        .await
        .unwrap_err()
        .to_string()
        .contains("join_requested_at_ms"));
}

#[tokio::test]
async fn split_v41_rolls_back_if_final_schema_is_incomplete() {
    let pool = init_memory_db().await.unwrap();
    legacy(&pool, false).await;
    // v41 の事前検査対象外。IF NOT EXISTS では不正な後続版の表が残る。
    sqlx::query("CREATE TABLE peace_signatures(schedule_id INTEGER)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(create_schema(&pool)
        .await
        .unwrap_err()
        .to_string()
        .contains("peace_signatures"));
    let row: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT user_version FROM pragma_user_version),
            (SELECT count(*) FROM pragma_table_info('war_members') WHERE name='join_requested_at_ms'),
            defense_suzerain_seat FROM war_members WHERE fid=3",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(row, (41, 0, 10));
}

#[tokio::test]
async fn split_v41_rejects_inconsistent_invitation_source() {
    for damage in [
        "UPDATE war_members SET defense_suzerain_seat=11 WHERE fid=3",
        "UPDATE war_members SET defense_protectorate_id=9 WHERE fid=3",
        "UPDATE war_members SET defense_suzerain_fid=2 WHERE fid=3",
        "UPDATE war_members SET joined=0 WHERE fid=1",
        "UPDATE war_members SET attacking=1 WHERE fid=1",
        "DELETE FROM war_members WHERE fid=1",
        "UPDATE war_members SET war_id=2 WHERE fid=1",
    ] {
        let pool = init_memory_db().await.unwrap();
        legacy(&pool, false).await;
        sqlx::query(damage).execute(&pool).await.unwrap();
        let error = create_schema(&pool).await.expect_err(damage);
        assert!(
            error.to_string().contains("defense_suzerain_seat"),
            "{error}"
        );
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, 41);
    }
}

#[tokio::test]
async fn split_v41_preserves_expired_invitation_history() {
    for change in [
        "DELETE FROM protectorates WHERE id=8",
        "DELETE FROM alliance_members WHERE id=10",
        "DELETE FROM factions WHERE id=1",
    ] {
        let pool = init_memory_db().await.unwrap();
        legacy(&pool, false).await;
        sqlx::query(change).execute(&pool).await.unwrap();
        create_schema(&pool).await.unwrap();
        create_schema(&pool).await.unwrap();
        let row: (i64, i64, i64, bool) = sqlx::query_as(
            "SELECT defense_suzerain_fid,defense_suzerain_seat,defense_protectorate_id,
             defense_invite_active FROM war_roster WHERE war_id=1 AND fid=3",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, (1, 10, 8, false), "{change}");
        sqlx::query("DELETE FROM campaigns WHERE id=1")
            .execute(&pool)
            .await
            .unwrap();
        create_schema(&pool).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM war_members")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
}

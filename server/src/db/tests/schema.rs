use super::super::schema::create_schema;
use super::super::*;
use sqlx::Row;

#[tokio::test]
async fn join_invited_records_all_newly_active_factions_once() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A1',1,1,'2026'),(2,1,'A2',2,2,'2026'),(3,1,'D1',3,3,'2026'),(4,1,'D2',4,4,'2026')",
        "INSERT INTO alliances VALUES(1,1,'Atk',1),(2,1,'Def',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id)
         VALUES(1,1,1),(1,1,2),(1,2,3),(1,2,4)",
        // A1 と D2 は開戦時点で停戦中のため、D2 は開戦時には未交戦（待機）になる。
        "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at) VALUES(1,1,4,5,'2026-01-01T00:00:00Z')",
    ] {
        sqlx::query(sql).execute(&mut *db).await.unwrap();
    }
    let war = wars::declare(&mut db, 1, 1, 3, "2026-01-01T00:00:00Z").await.unwrap();
    let before = wars::list(&mut *db, 1).await.unwrap();
    assert_eq!(before[0]["history"].as_array().unwrap().len(), 1);
    assert_eq!(before[0]["history"][0]["peak"], 2);
    assert_eq!(before[0]["history"][0]["entrants"], serde_json::json!([]));

    // A2 の任意参戦で (A2, D1) と (A2, D2) が同時に開戦し、A2 と待機中だった D2 の両方が初交戦する。
    assert!(wars::join_invited(&mut db, 1, war, 2, "2026-01-01T00:05:00Z").await.unwrap());
    let after = wars::list(&mut *db, 1).await.unwrap();
    let history = after[0]["history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1]["entrant"], 2);
    assert_eq!(history[1]["entrants"], serde_json::json!([2, 4]));
    assert_eq!(history[1]["peak"], 4);
    assert_eq!(history[1]["round"], 1);

    // 録画イベント war_joined にも初参戦者全員 [2, 4] が記録され、既交戦の D1(3) は含まれない
    let payload_raw: String = sqlx::query_scalar(
        "SELECT payload_json FROM timelapse_events WHERE season_id = 1 AND kind = 'war_joined' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&payload_raw).unwrap();
    assert_eq!(payload["entrants"], serde_json::json!([2, 4]));
    assert_eq!(payload["faction_id"], 2);
}

#[tokio::test]
async fn both_sides_must_match_and_opposing_rosters_cannot_merge() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    for sql in [
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<5)
         INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         SELECT i,1,'F'||i,i,i,'2026' FROM ids",
        "INSERT INTO alliances VALUES(1,1,'X',1),(2,1,'Y',2)",
    ] {
        sqlx::query(sql).execute(&mut *db).await.unwrap();
    }
    wars::declare(&mut db, 1, 1, 3, "2026").await.unwrap();
    wars::declare(&mut db, 1, 2, 4, "2026").await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,2)")
        .execute(&mut *db).await.unwrap();
    wars::merge_related(&mut db, 1, Some("2027"), Some(1)).await.unwrap();
    assert!(wars::list(&mut *db, 1).await.unwrap()[0]["parent_id"].is_null());
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,2,3),(1,2,4)")
        .execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO war_members(war_id,fid,name,attacking,joined)
        VALUES(1,5,'F5',0,1),(2,5,'F5',1,1)").execute(&mut *db).await.unwrap();
    wars::merge_related(&mut db, 1, Some("2027"), Some(2)).await.unwrap();
    assert!(wars::list(&mut *db, 1).await.unwrap()[0]["parent_id"].is_null());
    sqlx::query("DELETE FROM war_members WHERE fid=5").execute(&mut *db).await.unwrap();
    wars::merge_related(&mut db, 1, Some("2027"), Some(2)).await.unwrap();
    let groups = wars::list(&mut *db, 1).await.unwrap();
    assert_eq!(groups[0]["parent_id"], 1);
    assert_eq!(groups[1]["group_info"]["history"][0]["peak"], 4);
}

#[tokio::test]
async fn declaration_after_alliance_joins_an_existing_front_without_new_round() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
        VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026')")
        .execute(&mut *db).await.unwrap();
    let first = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
    sqlx::query("INSERT INTO alliances VALUES(1,1,'BC',1)").execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,3)")
        .execute(&mut *db).await.unwrap();
    let second = wars::declare(&mut db, 1, 1, 3, "2027").await.unwrap();
    let groups = wars::list(&mut *db, 1).await.unwrap();
    assert_eq!(groups[0]["id"], second);
    assert_eq!(groups[0]["parent_id"], first);
    let event = &groups[1]["group_info"]["history"][0];
    assert_eq!(event["round"], 1);
    assert_eq!(event["peak"], 3);
    let pairs: Vec<(i64,i64)> = sqlx::query_as(
        "SELECT faction_b,war_id FROM diplomacy_wars ORDER BY faction_b",
    ).fetch_all(&mut *db).await.unwrap();
    assert_eq!(pairs, vec![(2,first),(3,second)]);
    let now = "2026-12-27T01:02:03Z";
    sqlx::query("UPDATE timelapse_events SET created_at=? WHERE kind='war_declared' AND faction_b=3")
        .bind(now).execute(&mut *db).await.unwrap();
    assert_eq!(wars::list(&mut *db,1).await.unwrap()[0]["started_at"],"2027");
    sqlx::query("UPDATE campaigns SET started_at='1' WHERE id=?").bind(second).execute(&mut *db).await.unwrap();
    assert_eq!(wars::list(&mut *db,1).await.unwrap()[0]["started_at"],now);
    sqlx::query("DELETE FROM diplomacy_wars WHERE war_id=?").bind(second).execute(&mut *db).await.unwrap();
    let list = wars::list(&mut *db,1).await.unwrap();
    assert_eq!(list[0]["group_info"]["archived"][0]["started_at"],now);
    sqlx::query("UPDATE timelapse_events SET faction_b=2 WHERE faction_b=3").execute(&mut *db).await.unwrap();
    assert_eq!(wars::list(&mut *db,1).await.unwrap()[0]["group_info"]["archived"][0]["started_at"],"1");
}

#[tokio::test]
async fn recording_keeps_merged_solo_fronts_and_archived_scores() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
        VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026')")
        .execute(&mut *db).await.unwrap();
    let first = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
    let second = wars::declare(&mut db, 1, 1, 3, "2027").await.unwrap();
    sqlx::query("INSERT INTO alliances VALUES(1,1,'BC',1)").execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,3)")
        .execute(&mut *db).await.unwrap();
    wars::merge_related(&mut db, 1, Some("2028"), Some(1)).await.unwrap();
    for ended in [false, true] {
        if ended {
            sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=7 WHERE faction_b=2").execute(&mut *db).await.unwrap();
            sqlx::query("DELETE FROM diplomacy_wars WHERE faction_b=2").execute(&mut *db).await.unwrap();
        }
        let raw = timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(&mut db, 1, 1).await.unwrap();
        let snap: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let fronts = snap["campaigns"].as_array().unwrap();
        assert_eq!(fronts.len(), 2);
        assert_eq!(fronts[0]["id"], first);
        assert_eq!(fronts[1]["id"], second);
        for f in fronts {
            assert_eq!(f["parent_id"], first);
            assert_eq!(f["parent_defense_name"], "BC");
        }
        assert_eq!(fronts[0]["archived"], ended);
        assert_eq!(fronts[0]["members"][0]["captured"], if ended { 7 } else { 0 });
        assert!(fronts[0].get("offers").is_none());
    }
}

#[tokio::test]
async fn merging_wars_counts_each_faction_once_and_keeps_individual_pairs() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    for sql in [
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<6)
         INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         SELECT i,1,'F'||i,i,i,'2026' FROM ids",
        "INSERT INTO alliances VALUES(1,1,'X',1),(2,1,'Y',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,2)",
    ] {
        sqlx::query(sql).execute(&mut *db).await.unwrap();
    }
    for fid in 3..=6 {
        wars::declare(&mut db, 1, 1, fid, "2026").await.unwrap();
    }
    sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id)
        SELECT 1,2,id FROM factions WHERE id>=3").execute(&mut *db).await.unwrap();
    for _ in 0..2 {
        wars::merge_related(&mut db, 1, Some("2027"), Some(2)).await.unwrap();
    }
    let groups = wars::list(&mut *db, 1).await.unwrap();
    let info = &groups.last().unwrap()["group_info"];
    assert_eq!(info["history"].as_array().unwrap().len(), 1);
    assert_eq!(info["history"][0]["peak"], 5);
    assert_eq!(info["history"][0]["world"], 0);
    assert_eq!(info["history"][0]["attack_alliance"], 0);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM diplomacy_wars").fetch_one(&mut *db).await.unwrap();
    assert_eq!(count, 4);
    assert!(wars::join_invited(&mut db, 1, 1, 2, "2028").await.unwrap());
    let groups = wars::list(&mut *db, 1).await.unwrap();
    let history = &groups.last().unwrap()["group_info"]["history"];
    assert_eq!(history[1]["attack_alliance"], 1);
    assert_eq!(history[1]["world"], 0);
    assert_eq!(history[1]["peak"], 6);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM diplomacy_wars WHERE faction_a=2")
        .fetch_one(&mut *db).await.unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn campaign_history_tracks_real_participants_and_world_wars() {
    let pool = init_memory_db().await.unwrap();
    let mut db = pool.acquire().await.unwrap();
    for sql in [
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<12)
         INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         SELECT i,1,'F'||i,i,i,'2026' FROM ids",
        "INSERT INTO alliances VALUES(1,1,'X',1),(2,1,'Y',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id)
         SELECT 1,1+(id>3),id FROM factions WHERE id<=6",
    ] {
        sqlx::query(sql).execute(&mut *db).await.unwrap();
    }
    for round in 1..=2 {
        let war = wars::declare(&mut db, 1, 1, 4, "2026").await.unwrap();
        for fid in [2, 3] {
            assert!(wars::join_invited(&mut db, 1, war, fid, "2027").await.unwrap());
        }
        sqlx::query("DELETE FROM diplomacy_wars WHERE faction_a=2").execute(&mut *db).await.unwrap();
        let groups = wars::list(&mut *db, 1).await.unwrap();
        let events = groups[0]["history"].as_array().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["peak"], 4);
        assert_eq!(events[0]["attack_alliance"], 0);
        assert_eq!(events[0]["defense_alliance"], 1);
        assert_eq!(events[1]["attack_alliance"], 1);
        assert_eq!(events[1]["entrant"], 2);
        assert_eq!(events[1]["world"], 0);
        assert_eq!(events[2]["world"], 0);
        assert_eq!(events[2]["round"], round);
        assert_eq!(events[2]["peak"], 6);
        sqlx::query("DELETE FROM diplomacy_wars").execute(&mut *db).await.unwrap();
    }
}

#[tokio::test]
async fn scheduled_joint_peace_only_affects_remaining_participants() {
    for disband in [false, true] {
        let pool = init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026')",
            "INSERT INTO faction_members(faction_id,user_id,joined_at) SELECT id,id,'2026' FROM factions",
            "INSERT INTO alliances VALUES(1,1,'X',1)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,2)",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = wars::declare(&mut db, 1, 1, 3, "2026").await.unwrap();
        assert!(wars::join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES(1,?,1,3,5)")
            .bind(war).execute(&mut *db).await.unwrap();
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=1 OR ?")
            .bind(disband).execute(&mut *db).await.unwrap();
        drop(db);
        let groups = wars::list(&pool, 1).await.unwrap();
        assert_eq!(groups[0]["effective_in"].as_i64(), (!disband).then_some(5));
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE membership_clock SET ticks=5").execute(&mut *tx).await.unwrap();
        let mut notices = ceasefires::advance(&mut tx, 1, Default::default()).await.unwrap();
        if disband {
            assert!(notices.is_empty());
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM player_logs")
                .fetch_one(&mut *tx).await.unwrap(), 0);
        } else {
            assert_eq!(notices.len(), 1);
            notices[0].users.sort_unstable();
            assert_eq!(notices[0].users, [2, 3]);
            // 発効ログは脱退済みの旧代表(1)ではなく、実際に停戦した現代表(2)と相手(3)に紐づくこと
            let log_pair: (i64, i64) = sqlx::query_as(
                "SELECT faction_id, target_faction_id FROM player_logs WHERE category = 'diplomacy'",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            assert_eq!(log_pair, (2, 3));
        }
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM diplomacy_wars")
            .fetch_one(&mut *tx).await.unwrap(), if disband { 2 } else { 1 });
    }
}

#[tokio::test]
async fn alliance_wars_keeps_joint_offer_on_individual_peace() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026'),(4,1,'D',4,4,'2026')",
        "INSERT INTO alliances VALUES(1,1,'X',1),(2,1,'Y',2)",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id) VALUES(1,1,1,1),(2,1,1,2),(3,1,2,3),(4,1,2,4)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let mut db = pool.acquire().await.unwrap();
    let war = wars::declare(&mut db, 1, 1, 3, "2026").await.unwrap();
    assert!(wars::join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
    sqlx::query("DELETE FROM alliance_members WHERE faction_id=1")
        .execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO war_offers(war_id,sender,recipient) VALUES(?,2,3)")
        .bind(war).execute(&mut *db).await.unwrap();
    drop(db);
    for (fid, expected) in [(1, 1), (2, 0)] {
        let deleted = sqlx::query("DELETE FROM diplomacy_wars WHERE faction_a=? AND faction_b=3")
            .bind(fid).execute(&pool).await.unwrap();
        assert_eq!(deleted.rows_affected(), 1);
        let offers: i64 = sqlx::query_scalar("SELECT count(*) FROM war_offers")
            .fetch_one(&pool).await.unwrap();
        assert_eq!(offers, expected);
    }
}

#[tokio::test]
async fn keeps_pending_defense_after_attacker_leaves() {
    let pool = init_memory_db().await.unwrap();
    for sql in [
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id) VALUES(1,1,1,1),(2,1,2,2)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined) VALUES(1,1,'A',1,1,1),(1,2,'B',2,0,1)",
        "INSERT INTO war_wait VALUES(1,1,2)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    for (id, expected) in [(1, 1), (2, 0)] {
        sqlx::query("DELETE FROM alliance_members WHERE id=?").bind(id).execute(&pool).await.unwrap();
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM war_wait").fetch_one(&pool).await.unwrap(),expected);
    }
}

#[tokio::test]
async fn reopening_schema_preserves_settings() {
    let pool = init_memory_db().await.unwrap();
    save_setting(&pool, "game_title", "庭園").await.unwrap();
    create_schema(&pool).await.unwrap();
    assert_eq!(load_setting(&pool, "game_title").await.as_deref(), Some("庭園"));
}

#[tokio::test]
async fn player_logs_partial_indexes_are_used_in_query_plans() {
    let pool = init_memory_db().await.unwrap();
    insert_player_log_logged(
        &pool,
        PlayerLogInput::new(1, 1, "u1", 1, "diplomacy", "宣戦布告").with_target(2),
    ).await;
    insert_player_log_logged(
        &pool,
        PlayerLogInput::new(1, 2, "u2", 1, "faction", "申請送信").with_visibility(LOG_VISIBILITY_FACTION_MANAGER),
    )
    .await;
    let mut tx = begin_immediate(&pool).await.unwrap();
    insert_player_log(&mut *tx, PlayerLogInput::new(1, 3, "u3", 1, "faction", "参加承認").with_actor(1))
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let pool_ref = &pool;
    let explain = |sql: &'static str| async move {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {}", sql)))
            .fetch_all(pool_ref)
            .await
            .unwrap();
        rows.iter()
            .map(|r| r.get::<String, _>(3))
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let target_plan = explain(
        "SELECT id FROM player_logs WHERE season_id = 1 AND target_faction_id != 0 AND target_faction_id = 2 ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        target_plan.contains("idx_player_logs_season_target_fac_nz"),
        "target_faction_id 部分インデックスが使われるべきです: {}",
        target_plan
    );

    let fac_plan = explain(
        "SELECT id FROM player_logs WHERE season_id = 1 AND faction_id != 0 AND faction_id = 1 ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        fac_plan.contains("idx_player_logs_season_fac_nz"),
        "faction_id 部分インデックスが使われるべきです: {}",
        fac_plan
    );

    let user_plan = explain(
        "SELECT id FROM player_logs WHERE season_id = 1 AND user_id != 0 AND user_id = 1 ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        user_plan.contains("idx_player_logs_season_user_nz"),
        "user_id 部分インデックスが使われるべきです: {}",
        user_plan
    );

    let actor_plan = explain(
        "SELECT id FROM player_logs WHERE season_id = 1 AND actor_user_id != 0 AND actor_user_id = 1 ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        actor_plan.contains("idx_player_logs_season_actor_nz"),
        "actor_user_id 部分インデックスが使われるべきです: {}",
        actor_plan
    );

    let manager_plan = explain(
        "SELECT id FROM player_logs WHERE season_id = 1 AND visibility != 0 AND visibility IN (2, 3) ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        manager_plan.contains("idx_player_logs_season_private"),
        "visibility != 0 部分インデックスが使われるべきです: {}",
        manager_plan
    );

    let cross_season_private_plan = explain(
        "SELECT id FROM player_logs WHERE visibility != 0 ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        cross_season_private_plan.contains("idx_player_logs_private_id"),
        "全シーズン横断非公開ログでは idx_player_logs_private_id が使われるべきです: {}",
        cross_season_private_plan
    );

    let cross_season_cat_plan = explain(
        "SELECT * FROM (SELECT id FROM player_logs WHERE season_id = 2 AND category = 'system' ORDER BY id DESC LIMIT 10) UNION ALL SELECT * FROM (SELECT id FROM player_logs WHERE season_id = 1 AND category = 'system' ORDER BY id DESC LIMIT 10) ORDER BY id DESC LIMIT 10",
    )
    .await;
    assert!(
        cross_season_cat_plan.contains("idx_player_logs_season_cat"),
        "全シーズン横断カテゴリ UNION ALL では idx_player_logs_season_cat が使われるべきです: {}",
        cross_season_cat_plan
    );
}

#[tokio::test]
async fn sessions_use_expires_at_unix_index() {
    let pool = init_memory_db().await.unwrap();
    for table in ["sessions", "admin_sessions"] {
        let sql = sessions::expired_session_sql(table);
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
            .bind(100_i64)
            .bind(500)
            .fetch_all(&pool)
            .await
            .unwrap();
        let plan = rows.iter().map(|r| r.get::<String, _>(3)).collect::<Vec<_>>().join(" | ");
        println!("{plan}");
        assert!(plan.contains(&format!("SEARCH {table} USING INDEX idx_{table}_expires_at_unix"))
            && plan.contains("expires_at_unix<"), "{plan}");
    }
}

#[tokio::test]
async fn incompatible_db_is_rejected_before_wal_changes_the_file() {
    let path = std::env::temp_dir().join(format!("seiryokuzu_{}.db", rand::random::<u64>()));
    let opts = SqliteConnectOptions::new().filename(&path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("CREATE TABLE existing_data (id INTEGER PRIMARY KEY)")
        .execute(&mut conn).await.unwrap();
    conn.close().await.unwrap();

    let before = std::fs::read(&path).unwrap();
    let err = init_db(&path).await.unwrap_err().to_string();
    let after = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(before, after);
    assert!(err.contains("SEIRYOKUZU_DB_PATH"), "{err}");
}

#[tokio::test]
async fn init_db_rejects_memory_path_for_production_pool() {
    for raw in [
        ":memory:",
        "file::memory:",
        "file::memory:#frag",
        "file::memory:?cache=shared",
        "file:test?mode=memory",
        "file:test?mode=memory#frag",
        "FILE:test?cache=shared&mode=memory#anchor",
        "file:plain.db",
    ] {
        let err = init_db_with_synchronous(std::path::Path::new(raw), false)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("インメモリ DB") || err.contains("SQLite URI"), "{raw}: {err}");
    }

    // 日本語を含む相対パス・絶対パスで UTF-8 境界パニックを起こさず受理する
    assert!(crate::config::unsupported_runtime_db_path_reason(std::path::Path::new("勢力図.db")).is_none());
    assert!(crate::config::unsupported_runtime_db_path_reason(std::path::Path::new("データ/勢力図.db")).is_none());
    let jp_base = std::env::temp_dir().join(format!(
        "勢力図_テスト_{}",
        rand::random::<u64>()
    ));
    let jp_db_path = jp_base.join("日本語フォルダ").join("勢力図.db");
    let jp_pool = init_db(&jp_db_path)
        .await
        .expect("日本語を含むファイルパスはパニックせず受け付けるべきです");
    save_setting(&jp_pool, "jp_probe", "ok").await.unwrap();
    assert_eq!(load_setting(&jp_pool, "jp_probe").await.as_deref(), Some("ok"));
    jp_pool.close().await;
    let _ = std::fs::remove_dir_all(&jp_base);

    // 通常ディレクトリ名・ファイル名に "mode=memory" が含まれるだけの実ファイルパスは受け付ける
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_mode=memory_{}",
        rand::random::<u64>()
    ));
    let db_path = base.join("mode=memory").join("app_mode=memory.db");
    let pool = init_db(&db_path).await.expect("mode=memory を含む通常パスは受け付けるべきです");
    save_setting(&pool, "probe", "ok").await.unwrap();
    assert_eq!(load_setting(&pool, "probe").await.as_deref(), Some("ok"));
    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn ensure_private_dir_creates_nested_dirs_and_rejects_regular_file() {
    let base = std::env::temp_dir().join(format!("seiryokuzu_privdir_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&base).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // 既存ディレクトリに対して呼び出してもエラーにならず、Unix では権限を変更しない
    ensure_private_dir(&base).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&base).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "既存ディレクトリの権限を変更してはいけません");
    }

    // 新規サブディレクトリは作成され、Unix では 0700 で保護される（親の権限は維持）
    let nested = base.join("child").join("grandchild");
    ensure_private_dir(&nested).unwrap();
    assert!(nested.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let base_mode = std::fs::metadata(&base).unwrap().permissions().mode() & 0o777;
        let child_mode = std::fs::metadata(base.join("child")).unwrap().permissions().mode() & 0o777;
        let nested_mode = std::fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
        assert_eq!(base_mode, 0o755);
        assert_eq!(child_mode & 0o077, 0);
        assert_eq!(nested_mode & 0o077, 0);
    }

    // 通常ファイルパスをディレクトリとして渡した場合はエラーになる
    let file_path = base.join("not_a_dir");
    std::fs::write(&file_path, b"x").unwrap();
    assert!(ensure_private_dir(&file_path).is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unrelated_alliance_leave_preserves_joint_war_offer_while_rep_leave_invalidates_it() {
    let pool = init_memory_db().await.unwrap();
    // 戦争1: 同盟X(盟主1は未参戦、加盟2が参戦) vs 勢力3(単独)。代表は 1 と 3。
    // 勢力3は別同盟Zにも後から加入している。
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
         VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026'),(4,1,'D',4,4,'2026')",
        "INSERT INTO alliances VALUES(1,1,'X',1),(2,1,'Z',2)",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id)
         VALUES(10,1,1,1),(11,1,1,2),(20,1,2,3),(21,1,2,4)",
        "INSERT INTO campaigns(id,season_id,origin,target,started_at,attack_name) VALUES(1,1,2,3,'2026','X')",
        "INSERT INTO diplomacy_wars(season_id,faction_a,faction_b,started_at,war_id) VALUES(1,2,3,'2026',1)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined)
         VALUES(1,2,'B',11,1,1),(1,3,'C',NULL,0,1)",
        "INSERT INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(1,3,1,20,30)",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }

    // 未参戦・非代表の離脱では、提案IDも期限も変わらない。
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(5,1,'E',5,5,'2026')",
        "INSERT INTO alliance_members(id,season_id,alliance_id,faction_id) VALUES(30,1,1,5)",
        "INSERT INTO war_members(war_id,fid,name,seat,attacking,joined) VALUES(1,5,'E',30,1,0)",
        "DELETE FROM alliance_members WHERE id=30",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let offer: (i64, i64, i64) = sqlx::query_as(
        "SELECT id,expires_tick,effective_tick FROM war_offers WHERE war_id=1"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(offer, (1, 20, 30));

    // 代表が同じでも、交戦ペアの離脱なら失効する。
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM alliance_members WHERE id=11").execute(&mut *tx).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM war_offers")
        .fetch_one(&mut *tx).await.unwrap(), 0);
    tx.rollback().await.unwrap();

    // 無関係な同盟Zからの離脱では戦争1の提案は消えない
    sqlx::query("DELETE FROM alliance_members WHERE id = 20")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM war_offers WHERE war_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );

    // 同盟Xの代表である勢力1（war_members に席は無いが代表）が離脱すると代表が2に変わるため提案が消える
    sqlx::query("DELETE FROM alliance_members WHERE id = 10")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM war_offers WHERE war_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

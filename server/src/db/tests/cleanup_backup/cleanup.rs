use super::*;

#[tokio::test]
async fn cleanup_timelapse_colors_preserves_retained_and_recent_seasons() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO timelapse_archives VALUES (2, 2, 0, 1, 5, 8, 1)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO timelapse_faction_colors (season_id, frame_id, faction_id, color_id)
                 VALUES (1, 1, 1, 2), (2, 2, 1, 3), (3, 3, 1, 4)")
        .execute(&pool).await.unwrap();
    cleanup_old_data(&pool, 6).await;
    let remaining: Vec<i64> = sqlx::query_scalar(
        "SELECT season_id FROM timelapse_faction_colors ORDER BY season_id",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(remaining, [2, 3]);
}

#[tokio::test]
async fn cleanup_timelapse_diplomacy_preserves_retained_and_recent_seasons() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO timelapse_archives VALUES (2, 2, 0, 1, 5, 8, 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO timelapse_diplomacy_snapshots (season_id, frame_id, state_json)
         VALUES (1, 1, '{}'), (2, 2, '{}'), (3, 3, '{}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO timelapse_events (season_id, tick_number, kind, payload_json, created_at)
         VALUES (1, 1, 'war_declared', '{}', '2026'), (2, 1, 'war_declared', '{}', '2026'), (3, 1, 'war_declared', '{}', '2026')",
    )
    .execute(&pool)
    .await
    .unwrap();
    cleanup_old_data(&pool, 6).await;
    let remaining_snaps: Vec<i64> = sqlx::query_scalar(
        "SELECT season_id FROM timelapse_diplomacy_snapshots ORDER BY season_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let remaining_events: Vec<i64> = sqlx::query_scalar(
        "SELECT season_id FROM timelapse_events ORDER BY season_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_snaps, [2, 3]);
    assert_eq!(remaining_events, [2, 3]);
}

#[tokio::test]
async fn cleanup_finds_standalone_alliance_cooldowns() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO alliance_cooldowns(season_id,faction_id,remaining_ticks) VALUES(1,1,3),(2,1,3)").execute(&pool).await.unwrap();
    cleanup_old_data(&pool, 5).await;
    let remaining: Vec<i64> = sqlx::query_scalar("SELECT season_id FROM alliance_cooldowns")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(remaining, [2]);
}

#[tokio::test]
async fn cleanup_finds_standalone_ceasefire_schedules_and_cooldowns() {
    for (table, insert_sql) in [
        (
            "ceasefire_schedules",
            "INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES (1,0,1,2,10),(2,0,1,2,10)",
        ),
        (
            "ceasefire_cooldowns",
            "INSERT INTO ceasefire_cooldowns VALUES (1,0,1,2,10),(2,0,1,2,10)",
        ),
    ] {
        let pool = init_memory_db().await.unwrap();
        sqlx::query(insert_sql).execute(&pool).await.unwrap();
        cleanup_old_data(&pool, 5).await;
        let remaining: Vec<i64> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT season_id FROM {table}")))
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(remaining, [2], "{table} の旧シーズン行が削除されるべきです");
    }
}

#[tokio::test]
async fn cleanup_old_data_protects_non_territory_logs_from_territory_flood() {
    let pool = init_memory_db().await.unwrap();
    // 重要な外交・システムログを先に挿入
    insert_player_log_logged(&pool, PlayerLogInput::new(1, 1, "u1", 1, "diplomacy", "勢力「B」へ宣戦布告した")).await;
    insert_player_log_logged(&pool, PlayerLogInput::new(1, 0, "システム", 0, "system", "Tick #1 が完了した")).await;

    // 大量（上限+50件）の territory ログを後から挿入
    let terr_cap = crate::db::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
    let mut tx = begin_immediate(&pool).await.unwrap();
    for i in 0..(terr_cap + 50) {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(1, 1, "u1", 1, "territory", &format!("({}, 0) の空き地を塗った (-1 AP)", i % 250)),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    cleanup_old_data(&pool, 1).await;

    let terr_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND category = 'territory'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(terr_count, terr_cap);

    let dip_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND category = 'diplomacy'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let sys_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND category = 'system'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dip_count, 1, "塗りログが大量でも外交ログは保護されるべきです");
    assert_eq!(sys_count, 1, "塗りログが大量でもシステムログは保護されるべきです");

    let min_terr_id: i64 = sqlx::query_scalar(
        "SELECT MIN(id) FROM player_logs WHERE season_id = 1 AND category = 'territory'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(min_terr_id > 50, "最新15,000件が残るべきです (min_id={})", min_terr_id);
}

#[tokio::test]
async fn cleanup_old_data_keeps_exactly_four_recent_seasons() {
    let pool = init_memory_db().await.unwrap();
    for sid in 1..=4 {
        sqlx::query("INSERT INTO faction_history (season_id, faction_id, color_id, name) VALUES (?, 10, 1, 'test')")
            .bind(sid)
            .execute(&pool)
            .await
            .unwrap();
    }

    // 現シーズン=4 のときは 1..=4 の4シーズンがすべて残る
    cleanup_old_data(&pool, 4).await;
    let seasons_at_4: Vec<i64> =
        sqlx::query_scalar("SELECT season_id FROM faction_history ORDER BY season_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(seasons_at_4, vec![1, 2, 3, 4]);

    // シーズン5を追加して現シーズン=5 でクリーンアップするとシーズン1が削除され、2..=5 の4シーズンが残る
    sqlx::query("INSERT INTO faction_history (season_id, faction_id, color_id, name) VALUES (5, 10, 1, 'test')")
        .execute(&pool)
        .await
        .unwrap();
    cleanup_old_data(&pool, 5).await;
    let seasons_at_5: Vec<i64> =
        sqlx::query_scalar("SELECT season_id FROM faction_history ORDER BY season_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(seasons_at_5, vec![2, 3, 4, 5]);
}

#[tokio::test]
async fn cleanup_old_data_trims_retained_past_seasons_and_fetch_distinct_seasons() {
    let pool = init_memory_db().await.unwrap();
    assert!(fetch_distinct_log_seasons(&pool).await.unwrap().is_empty());

    // 保持対象である過去シーズン3に上限超過分の塗りログを追加
    let terr_cap = crate::db::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
    let mut tx = begin_immediate(&pool).await.unwrap();
    for i in 0..(terr_cap + 20) {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(3, 1, "u1", 1, "territory", &format!("({}, 0) を塗った", i % 100)),
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    insert_player_log_logged(&pool, PlayerLogInput::new(5, 0, "システム", 0, "system", "シーズン5開始")).await;

    assert_eq!(fetch_distinct_log_seasons(&pool).await.unwrap(), vec![5, 3]);

    // シーズン1が存在しない状態で現シーズン=5としてクリーンアップすると、シーズン3も上限件数へトリムされる
    cleanup_old_data(&pool, 5).await;
    let s3_terr_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 3 AND category = 'territory'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(s3_terr_count, terr_cap);

    // 2回目は削除対象なしのためノーオペレーションで正常完了する
    cleanup_old_data(&pool, 5).await;
}

#[tokio::test]
async fn cleanup_old_data_with_shutdown_stops_immediately_when_signaled() {
    let pool = init_memory_db().await.unwrap();
    insert_player_log_logged(&pool, PlayerLogInput::new(1, 1, "old_u", 1, "system", "旧シーズンログ")).await;

    let (_tx, rx) = tokio::sync::watch::channel(true);
    cleanup_old_data_with_shutdown(&pool, 5, Some(&rx)).await;

    let s1_log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(s1_log_count, 1, "シャットダウンシグナル時は削除せず即終了すべきです");
}

#[tokio::test]
async fn cleanup_old_data_batch_deletes_over_batch_size() {
    let pool = init_memory_db().await.unwrap();
    for sid in [1i64, 5i64] {
        sqlx::query("INSERT INTO faction_history (season_id, faction_id, color_id, name) VALUES (?, 10, 1, 'test')")
            .bind(sid)
            .execute(&pool)
            .await
            .unwrap();
    }

    let mut tx = begin_immediate(&pool).await.unwrap();
    for i in 0..2_500 {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(1, 1, "old_u", 1, "territory", &format!("({}, 1) を塗った", i % 100)),
        )
        .await
        .unwrap();
    }
    let terr_cap = crate::db::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
    for i in 0..(terr_cap + 2_500) {
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(5, 2, "cur_u", 2, "territory", &format!("({}, 2) を塗った", i % 100)),
        )
        .await
        .unwrap();
    }
    insert_player_log(&mut *tx, PlayerLogInput::new(5, 0, "システム", 0, "system", "重要システムログ"))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    cleanup_old_data(&pool, 5).await;

    let s1_log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(s1_log_count, 0, "旧シーズンログはバッチ削除で全削除されるべきです");

    let s1_season_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM faction_history WHERE season_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(s1_season_count, 0, "旧シーズンレコードも削除されるべきです");

    let s5_terr_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 5 AND category = 'territory'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(s5_terr_count, terr_cap, "現シーズン塗りログはバッチ削除で上限件数に揃うべきです");

    let s5_sys_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 5 AND category = 'system'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(s5_sys_count, 1, "システムログは保持されるべきです");
}

#[tokio::test]
async fn cleanup_old_data_keeps_two_blob_seasons_and_continues_incremental_vacuum() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_db_cleanup_vacuum_test_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let db_path = temp_dir.join("cleanup.db");
    let pool = init_db(&db_path).await.unwrap();
    let now = now_rfc3339();

    for sid in 1i64..=5 {
        sqlx::query("INSERT INTO faction_history (season_id, faction_id, color_id, name) VALUES (?, 10, 1, 'test')")
            .bind(sid)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO season_map_meta (season_id, board_width, board_height, land_ratio_pct, continent_ratio_pct, seed, updated_at) VALUES (?, 100, 100, 50, 80, 10, ?)")
            .bind(sid)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
        let blob = vec![0x5Au8; CHUNK_BYTE_LEN];
        for cid in 0..4 {
            sqlx::query("INSERT INTO chunks (season_id, chunk_id, data, updated_at) VALUES (?, ?, ?, ?)")
                .bind(sid)
                .bind(cid)
                .bind(&blob)
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
        }
        let big_tl = vec![0x77u8; 4096];
        for tick in 0..3 {
            sqlx::query("INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (?, ?, 100, 100, ?, ?)")
                .bind(sid)
                .bind(tick)
                .bind(&big_tl)
                .bind(&now)
                .execute(&pool)
                .await
                .unwrap();
        }
    }

    let mut tx = begin_immediate(&pool).await.unwrap();
    for sid in 1..=4 {
        archive_timelapse_in_tx(&mut tx, sid, 6 - sid, Default::default()).await.unwrap();
        sqlx::query("INSERT INTO timelapse_faction_names VALUES (?, 1, 10, 'test')")
            .bind(sid).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    cleanup_old_data(&pool, 5).await;
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_frames").fetch_one(&pool).await.unwrap(), 15);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM timelapse_faction_names").fetch_one(&pool).await.unwrap(), 4);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM faction_history").fetch_one(&pool).await.unwrap(), 5);

    let mut tx = begin_immediate(&pool).await.unwrap();
    apply_timelapse_retention(&mut tx, 1).await.unwrap();
    tx.commit().await.unwrap();
    cleanup_old_data(&pool, 5).await;
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT season_number FROM timelapse_archives").fetch_all(&pool).await.unwrap(), vec![2]);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT season_id FROM timelapse_faction_names").fetch_all(&pool).await.unwrap(), vec![4]);

    let seasons_left: Vec<i64> =
        sqlx::query_scalar("SELECT season_id FROM faction_history ORDER BY season_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(seasons_left, vec![2, 3, 4, 5], "faction_history は4世代保持されるべきです");

    let chunk_seasons: Vec<i64> =
        sqlx::query_scalar("SELECT DISTINCT season_id FROM chunks ORDER BY season_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(chunk_seasons, vec![4, 5], "chunks は2世代保持されるべきです");

    let tl_seasons: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT season_id FROM timelapse_frames ORDER BY season_id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        tl_seasons,
        vec![4, 5],
        "開催中と直近の終了済み1シーズンを保持する"
    );

    // 大量削除の残り freelist を模擬し、削除対象 0 件の次回呼び出しでも incremental_vacuum が働くことを検証
    let dummy_blob = vec![0xAAu8; 512 * 1024];
    sqlx::query("INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (5, 99, 100, 100, ?, ?)")
        .bind(&dummy_blob)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM timelapse_frames WHERE season_id = 5 AND tick_number = 99")
        .execute(&pool)
        .await
        .unwrap();
    let freelist_before: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(freelist_before > 0);

    cleanup_old_data(&pool, 5).await;
    let freelist_after: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        freelist_after, 0,
        "削除対象 0 件の回でも freelist が回収されるべきです (before={}, after={})",
        freelist_before, freelist_after
    );

    pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn map_regeneration_preserves_notification_id_sequence_and_cleanup_keeps_new_notifications() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'u1', 'h', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    // 旧世代で保持上限 (MAX_NOTIF_PER_CATEGORY) を超える通知を投入する
    let old_total = MAX_NOTIF_PER_CATEGORY + 5;
    for i in 0..old_total {
        sqlx::query(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, created_at)
             VALUES (1, 1, 'war', '侵略された！', ?, ?)",
        )
        .bind(format!("old-{i}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let old_max_id: i64 = sqlx::query_scalar("SELECT MAX(id) FROM user_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();

    // マップ再生成のリセットを実行する
    let mut tx = begin_immediate(&pool).await.unwrap();
    reset_season_entities_in_tx(&mut tx).await.unwrap();
    tx.commit().await.unwrap();

    // 新世代のユーザーと通知を作成する（通知IDは旧世代の最大値より大きい値が採番されること）
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'u1_new', 'h', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO user_notifications (season_id, user_id, kind, title, message, created_at)
         VALUES (1, 1, 'war', '侵略された！', 'new-1', ?), (1, 1, 'war', '侵略された！', 'new-2', ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    let new_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM user_notifications WHERE season_id = 1 AND user_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(new_ids.len(), 2);
    assert!(
        new_ids[0] > old_max_id,
        "マップ再生成後も user_notifications の採番が維持されるべきです: old_max={old_max_id}, new_ids={new_ids:?}"
    );

    // 清掃を実行しても新世代の通知（保持上限以内）が1件も消えないこと
    cleanup_old_data(&pool, 1).await;
    let remaining_msgs: Vec<String> = sqlx::query_scalar(
        "SELECT message FROM user_notifications WHERE season_id = 1 AND user_id = 1 ORDER BY id ASC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_msgs, vec!["new-1".to_string(), "new-2".to_string()]);
}

#[tokio::test]
async fn notification_cleanup_preserves_post_regeneration_notifications() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_old', 'h', 10, 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 再生成前に 40 件の通知を作成（保持上限 30 件を超過させる）
    for i in 0..40 {
        sqlx::query(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, created_at) VALUES (1, 1, 'info', 'old', ?, ?)",
        )
        .bind(format!("old-{i}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    let max_old_id: i64 = sqlx::query_scalar("SELECT MAX(id) FROM user_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(max_old_id, 40);

    // マップ再生成相当のエンティティリセットを実行
    {
        let mut tx = begin_immediate(&pool).await.unwrap();
        reset_season_entities_in_tx(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    // 再生成後に同一 user_id=1 が作成され、保持対象となる 5 件の通知が入る
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_new', 'h', 10, 0, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();
    for i in 0..5 {
        sqlx::query(
            "INSERT INTO user_notifications (season_id, user_id, kind, title, message, created_at) VALUES (1, 1, 'info', 'new', ?, ?)",
        )
        .bind(format!("new-{i}"))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }

    // 1) user_notifications の採番がリセットされず旧 ID 範囲と衝突しないこと
    let min_new_id: i64 = sqlx::query_scalar("SELECT MIN(id) FROM user_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        min_new_id > max_old_id,
        "再生成後の通知ID ({min_new_id}) は旧ID上限 ({max_old_id}) より大きくなければなりません"
    );

    // 2) 整理を実行しても再生成後の保持対象通知 5 件がすべて残ること
    cleanup_old_data(&pool, 1).await;
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 5, "再生成後の保持対象通知が消えてはいけません");
}

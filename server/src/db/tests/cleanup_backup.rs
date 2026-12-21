use super::super::backup::TempBackupFileGuard;
use super::super::*;
use crate::board::CHUNK_BYTE_LEN;
use chrono::Utc;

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
    sqlx::query("INSERT INTO alliance_cooldowns VALUES(1,1,3),(2,1,3)").execute(&pool).await.unwrap();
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
            sqlx::query_scalar(&format!("SELECT season_id FROM {table}"))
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
    let terr_cap = super::super::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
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
    let terr_cap = super::super::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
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
    let terr_cap = super::super::cleanup::MAX_TERRITORY_LOGS_PER_SEASON;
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
async fn file_db_auto_vacuum_wal_truncate_and_backup_database_work() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_db_backup_test_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let db_path = temp_dir.join("main.db");
    let backup_path = temp_dir.join("backups").join("snapshot.db");

    let pool = init_db(&db_path).await.unwrap();
    let auto_vacuum_mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(auto_vacuum_mode, 2, "auto_vacuum は INCREMENTAL (2) であるべきです");

    save_setting(&pool, "backup_test_key", "backup_value_123")
        .await
        .unwrap();

    backup_database(&pool, &backup_path).await.unwrap();
    assert!(
        backup_database(&pool, &backup_path).await.is_err(),
        "既存ファイルへの上書きバックアップは拒否されるべきです"
    );

    let (_busy, _log, _ckpt) = checkpoint_wal_truncate(&pool).await.unwrap();
    pool.close().await;

    let backup_pool = init_db(&backup_path).await.unwrap();
    let loaded = load_setting(&backup_pool, "backup_test_key").await;
    assert_eq!(loaded.as_deref(), Some("backup_value_123"));
    backup_pool.close().await;

    let _ = std::fs::remove_dir_all(&temp_dir);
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
async fn init_db_with_synchronous_sets_expected_pragma() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_sync_mode_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let normal_path = tmp_dir.join("normal.db");
    let (normal_pool, checkpoint) = init_db_with_synchronous(&normal_path, false).await.unwrap();
    let normal_val: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&normal_pool)
        .await
        .unwrap();
    assert_eq!(normal_val, 1);
    for n in 0..512 {
        save_setting(&normal_pool, "write_probe", &n.to_string()).await.unwrap();
    }
    tokio::time::timeout(std::time::Duration::from_secs(1), checkpoint.notified())
        .await.expect("書き込み閾値で通知されませんでした");
    normal_pool.close().await;

    let full_path = tmp_dir.join("full.db");
    let (full_pool, _) = init_db_with_synchronous(&full_path, true).await.unwrap();
    let full_val: i64 = sqlx::query_scalar("PRAGMA synchronous")
        .fetch_one(&full_pool)
        .await
        .unwrap();
    assert_eq!(full_val, 2);
    full_pool.close().await;

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn create_timestamped_backup_and_rotation_keeps_latest_n() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_rot_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("main.db");
    let backup_dir = tmp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();

    let pool = init_db(&db_path).await.unwrap();
    save_setting(&pool, "backup_probe", "ok").await.unwrap();

    let b1 = create_timestamped_backup(&pool, &backup_dir, 2)
        .await
        .unwrap()
        .backup;
    let b2 = create_timestamped_backup(&pool, &backup_dir, 2)
        .await
        .unwrap()
        .backup;
    let b3 = create_timestamped_backup(&pool, &backup_dir, 2)
        .await
        .unwrap()
        .backup;
    assert!(b3.size_bytes > 0);
    assert!(b1.filename < b2.filename && b2.filename < b3.filename);

    let listed = list_backups(&backup_dir).unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].filename, b3.filename);
    assert_eq!(listed[1].filename, b2.filename);

    // バックアップ完了後に .tmp 一時ファイルが残留していないこと
    let entries: Vec<String> = std::fs::read_dir(&backup_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        entries.iter().all(|name| !name.contains(".tmp.")),
        "一時バックアップファイルが残留してはいけません: {:?}",
        entries
    );

    // バックアップファイルを開いて中身が保持されていること
    let restored_pool = init_db(&backup_dir.join(&b3.filename)).await.unwrap();
    assert_eq!(
        load_setting(&restored_pool, "backup_probe").await.unwrap(),
        "ok"
    );
    restored_pool.close().await;

    let manual = backup_dir.join("seiryokuzu_backup_manual.db");
    std::fs::write(&manual, b"manual").unwrap();
    let owner_id = ensure_backup_owner_id(&pool).await.unwrap();
    let ns_tag = backup_namespace_tag(&owner_id, &db_path);
    let owned_old = format!("seiryokuzu_backup_{ns_tag}_29990101_000000_000_01.db");
    let legacy_unattributed = "seiryokuzu_backup_29990101_000000_000_01.db";
    for name in [
        "seiryokuzu_backup_20260101_000000.db",
        legacy_unattributed,
        owned_old.as_str(),
    ] {
        std::fs::write(backup_dir.join(name), b"old").unwrap();
    }
    let latest = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap();
    assert!(latest.rotation_warning.is_none());
    let latest = latest.backup;
    assert!(backup_dir.join("seiryokuzu_backup_20260101_000000.db").exists());
    assert!(
        backup_dir.join(legacy_unattributed).exists(),
        "帰属不明の旧世代バックアップは自動削除されてはいけません"
    );
    assert!(
        !backup_dir.join(&owned_old).exists(),
        "同一DB帰属の古い世代はローテーション対象として削除されるべきです"
    );
    assert_eq!(std::fs::read(manual).unwrap(), b"manual");
    let remaining = list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].filename, latest.filename);
    pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn temp_backup_file_guard_removes_on_drop_and_preserves_when_defused() {
    let dir = std::env::temp_dir();
    let drop_path = dir.join(format!("seiryokuzu_guard_drop_{}.tmp", std::process::id()));
    let keep_path = dir.join(format!("seiryokuzu_guard_keep_{}.tmp", std::process::id()));
    std::fs::write(&drop_path, b"temp").unwrap();
    std::fs::write(&keep_path, b"temp").unwrap();

    {
        let _guard = TempBackupFileGuard(Some(drop_path.clone()));
    }
    assert!(!drop_path.exists(), "defuse されずに drop した一時ファイルは削除されるべき");

    {
        let mut guard = TempBackupFileGuard(Some(keep_path.clone()));
        guard.defuse();
    }
    assert!(keep_path.exists(), "defuse 済みのファイルは残るべき");
    let _ = std::fs::remove_file(&keep_path);
}

#[tokio::test]
async fn checkpoint_wal_periodic_runs_cleanly_on_file_wal_db() {
    let dir = std::env::temp_dir().join(format!(
        "seiryokuzu_wal_ckpt_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("wal_test.db");
    let pool = crate::db::init_db(&db_path).await.unwrap();

    // 設定を書き込んで WAL フレームを生成し、定期チェックポイントがエラーなく実行できることを検証
    crate::db::save_setting(&pool, "wal_test_key", "val")
        .await
        .unwrap();
    crate::db::checkpoint_wal_periodic(&pool).await;
    let val = crate::db::load_setting(&pool, "wal_test_key").await;
    assert_eq!(val.as_deref(), Some("val"));

    pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn backup_shutdown_interrupt_and_startup_temp_cleanup_behave_safely() {
    let dir = std::env::temp_dir().join(format!(
        "seiryokuzu_bk_cleanup_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let pool = init_memory_db().await.unwrap();

    // 1) シャットダウン通知済みの場合はバックアップを実行せずエラー終了し、一時ファイルも残さない
    let (stx, srx) = tokio::sync::watch::channel(true);
    let _keep_tx = stx;
    let err = create_timestamped_backup_with_shutdown(&pool, &dir, 3, None, Some(&srx))
        .await
        .unwrap_err();
    assert!(err.contains("シャットダウン"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    // 2) 起動時の一時ファイル掃除は当該 DB 専用の .tmp. を削除し、他 DB の .tmp. や通常バックアップは保持する
    let db_a = dir.join("main.db");
    let owner_a = "111111111111";
    let owner_b = "222222222222";
    let ns_a = backup_namespace_tag(owner_a, &db_a);
    let ns_b = backup_namespace_tag(owner_b, &db_a);
    let my_tmp = dir.join(format!(
        ".seiryokuzu_backup_{ns_a}_20260101_000000_000.db.tmp.{}.1",
        std::process::id()
    ));
    let stale_tmp = dir.join(format!(
        ".seiryokuzu_backup_{ns_a}_20260101_000000_000.db.tmp.999999999.1"
    ));
    let other_db_tmp = dir.join(format!(
        ".seiryokuzu_backup_{ns_b}_20260101_000000_000.db.tmp.999999999.1"
    ));
    let normal_backup = dir.join("seiryokuzu_backup_20260101_000000.db");
    std::fs::write(&my_tmp, b"same-pid-crash").unwrap();
    std::fs::write(&stale_tmp, b"stale").unwrap();
    std::fs::write(&other_db_tmp, b"other").unwrap();
    std::fs::write(&normal_backup, b"ok").unwrap();
    cleanup_stale_backup_temps_on_startup_for_owner(&dir, &db_a, owner_a, None);
    assert!(!my_tmp.exists(), "起動時は同一 PID の残存一時ファイルも削除されるべきです");
    assert!(!stale_tmp.exists(), "他 PID の残存一時ファイルは削除されるべきです");
    assert!(other_db_tmp.exists(), "他 DB の一時ファイルは削除されてはいけません");
    assert!(normal_backup.exists(), "通常のバックアップファイルは保持されるべきです");

    pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn create_online_backup_rejects_existing_dest_and_temp_guard_cleans_up() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_err_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // 1) 既存ファイルへの上書きバックアップは拒否される
    let existing_dest = tmp_dir.join("already_exists.db");
    std::fs::write(&existing_dest, b"keep-me").unwrap();
    let pool = init_memory_db().await.unwrap();
    let err = backup_database(&pool, &existing_dest).await.unwrap_err();
    assert!(
        err.contains("既に存在"),
        "既存パス拒否エラーが返るべきです: {err}"
    );
    assert_eq!(std::fs::read(&existing_dest).unwrap(), b"keep-me");

    // 2) TempBackupFileGuard は Drop 時に一時ファイルを削除する
    let tmp_file = tmp_dir.join(".seiryokuzu_backup_test.tmp");
    std::fs::write(&tmp_file, b"partial").unwrap();
    {
        let _guard = backup::TempBackupFileGuard(Some(tmp_file.clone()));
    }
    // 非同期ランタイム上の Drop は spawn_blocking で削除するため短時間待機
    for _ in 0..20 {
        if !tmp_file.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!tmp_file.exists(), "TempBackupFileGuard Drop 後に一時ファイルが削除されるべきです");

    let _ = std::fs::remove_dir_all(&tmp_dir);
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
async fn backup_rotation_isolates_different_dbs_and_rejects_active_db_collision() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_iso_{}",
        rand::random::<u64>()
    ));
    let shared_backups = base.join("shared_backups");
    std::fs::create_dir_all(&shared_backups).unwrap();

    let db_a_path = base.join("a.db");
    let db_b_path = base.join("b.db");
    let pool_a = init_db(&db_a_path).await.unwrap();
    let pool_b = init_db(&db_b_path).await.unwrap();

    // DB B のバックアップと帰属不明の旧世代を作成
    let b1 = create_timestamped_backup(&pool_b, &shared_backups, 5)
        .await
        .unwrap()
        .backup;
    let legacy = shared_backups.join("seiryokuzu_backup_20260101_000000_000.db");
    std::fs::write(&legacy, b"legacy-unattributed").unwrap();

    // DB A で keep_count=1 のバックアップを2回実行しても DB B と旧世代は一切消えない
    let _a1 = create_timestamped_backup(&pool_a, &shared_backups, 1)
        .await
        .unwrap();
    let a2 = create_timestamped_backup(&pool_a, &shared_backups, 1)
        .await
        .unwrap()
        .backup;
    assert!(shared_backups.join(&b1.filename).exists(), "他DBのバックアップが削除されてはいけません");
    assert!(legacy.exists(), "帰属不明の旧世代バックアップが削除されてはいけません");
    let owner_a = load_backup_owner_id(&pool_a).await.unwrap().unwrap();
    let owner_b = load_backup_owner_id(&pool_b).await.unwrap().unwrap();
    assert_ne!(owner_a, owner_b);
    let a_list = list_backups_for_owner(&shared_backups, &db_a_path, &owner_a, None).unwrap();
    assert_eq!(a_list.len(), 1);
    assert_eq!(a_list[0].filename, a2.filename);
    let b_list = list_backups_for_owner(&shared_backups, &db_b_path, &owner_b, None).unwrap();
    assert_eq!(b_list.len(), 1);
    assert_eq!(b_list[0].filename, b1.filename);

    pool_a.close().await;
    pool_b.close().await;

    // 稼働中 DB 本体がバックアップ先ディレクトリ内でバックアップ名と衝突する場合は掃除・作成前に拒否する
    let colliding_db = shared_backups.join("seiryokuzu_backup_20260102_000000_000.db");
    let pool_c = init_db(&colliding_db).await.unwrap();
    let err = create_timestamped_backup(&pool_c, &shared_backups, 1)
        .await
        .unwrap_err();
    assert!(err.contains("衝突"), "{err}");
    assert!(colliding_db.exists(), "稼働中DB本体が削除されてはいけません");
    pool_c.close().await;

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn backup_reports_partial_success_on_rotation_failure_and_retries_rotation_only() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_partial_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    let first = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap();
    assert!(first.rotation_warning.is_none());
    let old_path = backup_dir.join(&first.backup.filename);

    // プラットフォーム依存で旧ファイルの削除失敗を再現する（Windows は排他ロック、Unix はディレクトリ書き込み禁止だと新規作成も失敗するため、
    // Windows では create_timestamped_backup で直接部分成功を検証し、全環境で rotate_backups_for_db の単体再試行を検証する）
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&old_path)
            .unwrap();
        let second = create_timestamped_backup(&pool, &backup_dir, 1)
            .await
            .unwrap();
        assert!(
            second.rotation_warning.is_some(),
            "コピー成功後に世代整理だけ失敗した場合は部分成功の警告が返るべきです"
        );
        assert!(backup_dir.join(&second.backup.filename).exists());
        assert!(old_path.exists());
        drop(_lock);

        // コピーを増やさず世代整理だけ再試行すると、古い1件だけ削除され最新1件が残る
        let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
        let deleted =
            rotate_backups_for_owner(&backup_dir, &db_path, &owner_id, None, 1, None).unwrap();
        assert_eq!(deleted, 1);
        let remaining = list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].filename, second.backup.filename);
    }

    #[cfg(not(windows))]
    {
        let second = create_timestamped_backup(&pool, &backup_dir, 2)
            .await
            .unwrap();
        assert!(second.rotation_warning.is_none());
        let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
        let deleted =
            rotate_backups_for_owner(&backup_dir, &db_path, &owner_id, None, 1, None).unwrap();
        assert_eq!(deleted, 1);
        let remaining = list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].filename, second.backup.filename);
    }

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

// 同じ絶対パスを再利用しつつ、SQLite の関連ファイルを旧 DB ごと隔離する。
async fn replace_live_db_dir(dir: &Path) {
    let archived = dir.with_file_name("archived_data");
    // Windows ではプール終了直後のハンドル解放待ちに限り、退避だけを再試行する。
    #[cfg(windows)]
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while let Err(e) = std::fs::rename(dir, &archived) {
        #[cfg(windows)]
        if matches!(e.raw_os_error(), Some(5 | 32)) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            continue;
        }
        panic!(
            "DB ディレクトリ退避失敗 ({} -> {}): {e}",
            dir.display(),
            archived.display()
        );
    }
    std::fs::create_dir(dir)
        .unwrap_or_else(|e| panic!("DB ディレクトリ再作成失敗 ({}): {e}", dir.display()));
}

async fn init_container_db(path: &Path) -> SqlitePool {
    init_db(path)
        .await
        .unwrap_or_else(|e| panic!("init_db 失敗 ({}): {e}", path.display()))
}

#[tokio::test]
async fn identical_container_db_paths_sharing_backup_dir_do_not_collide() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_same_path_containers_{}",
        rand::random::<u64>()
    ));
    let shared_backups = base.join("shared_backups");
    std::fs::create_dir_all(&shared_backups).unwrap();
    // コンテナ内で同一パス (/app/data/seiryokuzu.db 相当) を使う2つの別DBを模擬する
    let data = base.join("data");
    let same_db_path = data.join("seiryokuzu.db");
    let deploy_id = "shared-env";
    let deploy = Some(deploy_id);

    let pool1 = init_container_db(&same_db_path).await;
    let bk1 = create_timestamped_backup_with_deploy_id(&pool1, &shared_backups, 1, deploy)
        .await
        .unwrap()
        .backup;
    let owner1 = load_backup_owner_id(&pool1).await.unwrap().unwrap();
    let ns1 = backup_namespace_tag_for_deploy(&owner1, deploy_id, &same_db_path);
    let temp_path = |ns: &str| {
        shared_backups.join(format!(
            ".seiryokuzu_backup_{ns}_20260101_000000_000.db.tmp.99999.1"
        ))
    };
    let tmp1 = temp_path(&ns1);
    std::fs::write(&tmp1, b"tmp1").unwrap();
    pool1.close().await;

    // パスとデプロイ ID は固定し、新規 DB の所有元 ID だけを変える。
    replace_live_db_dir(&data).await;
    let pool2 = init_container_db(&same_db_path).await;
    let first = create_timestamped_backup_with_deploy_id(&pool2, &shared_backups, 1, deploy)
        .await
        .unwrap();
    let owner2 = load_backup_owner_id(&pool2).await.unwrap().unwrap();
    let ns2 = backup_namespace_tag_for_deploy(&owner2, deploy_id, &same_db_path);
    assert_ne!(owner1, owner2);
    assert_ne!(ns1, ns2);

    let tmp2 = temp_path(&ns2);
    std::fs::write(&tmp2, b"tmp2").unwrap();
    cleanup_stale_backup_temps_on_startup_for_owner(&shared_backups, &same_db_path, &owner2, deploy);
    assert!(!tmp2.try_exists().unwrap());
    assert!(tmp1.is_file());

    let old = shared_backups.join(&first.backup.filename);
    assert!(old.is_file());
    assert!(first.rotation_warning.is_none());
    let latest = create_timestamped_backup_with_deploy_id(&pool2, &shared_backups, 1, deploy)
        .await
        .unwrap();
    assert!(latest.rotation_warning.is_none());
    assert_eq!(latest.auto_prune_removed_count, 1);
    assert!(!old.try_exists().unwrap());
    assert!(shared_backups.join(&latest.backup.filename).is_file());
    assert!(shared_backups.join(&bk1.filename).is_file());
    assert!(tmp1.is_file());

    for (owner, expected) in [(&owner1, &bk1), (&owner2, &latest.backup)] {
        let list = list_backups_for_owner(&shared_backups, &same_db_path, owner, deploy).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].filename, expected.filename);
    }

    pool2.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn cloned_backup_db_in_other_env_uses_separate_namespace_while_same_path_restore_keeps_history() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_clone_ns_{}",
        rand::random::<u64>()
    ));
    let shared_backups = base.join("shared_backups");
    std::fs::create_dir_all(&shared_backups).unwrap();

    // 1) 元 DB (prod.db) のバックアップと一時ファイルを作成
    let prod_db = base.join("prod").join("seiryokuzu.db");
    let prod_pool = init_db(&prod_db).await.unwrap();
    let prod_bk = create_timestamped_backup(&prod_pool, &shared_backups, 5)
        .await
        .unwrap()
        .backup;
    let prod_owner = load_backup_owner_id(&prod_pool).await.unwrap().unwrap();
    let prod_ns = backup_namespace_tag(&prod_owner, &prod_db);
    let prod_tmp = shared_backups.join(format!(
        ".seiryokuzu_backup_{prod_ns}_20260101_000000_000.db.tmp.77777.1"
    ));
    std::fs::write(&prod_tmp, b"prod-tmp").unwrap();
    prod_pool.close().await;

    // 2) バックアップから別環境 (staging/seiryokuzu.db) へ複製して同じ shared_backups を使う
    let staging_db = base.join("staging").join("seiryokuzu.db");
    std::fs::create_dir_all(staging_db.parent().unwrap()).unwrap();
    std::fs::copy(shared_backups.join(&prod_bk.filename), &staging_db).unwrap();
    let staging_pool = init_db(&staging_db).await.unwrap();
    let staging_owner = load_backup_owner_id(&staging_pool).await.unwrap().unwrap();
    assert_eq!(
        prod_owner, staging_owner,
        "バックアップ複製直後は DB 内の owner_id は同一である前提です"
    );

    // 複製側は元 DB のバックアップ一覧に干渉せず、一時ファイルも消さない
    assert!(
        list_backups_for_owner(&shared_backups, &staging_db, &staging_owner, None)
            .unwrap()
            .is_empty(),
        "別環境の複製DBは元DBのバックアップ一覧を取り込んではいけません"
    );
    cleanup_stale_backup_temps_on_startup_for_owner(
        &shared_backups,
        &staging_db,
        &staging_owner,
        None,
    );
    assert!(prod_tmp.exists(), "複製DBの一時ファイル掃除が元DBの一時ファイルを消してはいけません");

    // 複製側で keep_count=1 のバックアップを2回実行しても元 DB のバックアップは一切消えない
    let _st1 = create_timestamped_backup(&staging_pool, &shared_backups, 1)
        .await
        .unwrap();
    let st2 = create_timestamped_backup(&staging_pool, &shared_backups, 1)
        .await
        .unwrap()
        .backup;
    assert!(
        shared_backups.join(&prod_bk.filename).exists(),
        "複製DBの世代整理が元DBのバックアップを消してはいけません"
    );
    let staging_list =
        list_backups_for_owner(&shared_backups, &staging_db, &staging_owner, None).unwrap();
    assert_eq!(staging_list.len(), 1);
    assert_eq!(staging_list[0].filename, st2.filename);
    staging_pool.close().await;

    // 3) 元 DB と同じ環境 (prod/seiryokuzu.db) へバックアップを通常復元した場合は元 DB の履歴を保つ
    for _ in 0..20 {
        let _ = std::fs::remove_file(&prod_db);
        let _ = std::fs::remove_file(prod_db.with_extension("db-wal"));
        let _ = std::fs::remove_file(prod_db.with_extension("db-shm"));
        if !prod_db.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    std::fs::copy(shared_backups.join(&prod_bk.filename), &prod_db).unwrap();
    let restored_prod = init_db(&prod_db).await.unwrap();
    let restored_owner = load_backup_owner_id(&restored_prod).await.unwrap().unwrap();
    let prod_list =
        list_backups_for_owner(&shared_backups, &prod_db, &restored_owner, None).unwrap();
    assert_eq!(prod_list.len(), 1);
    assert_eq!(
        prod_list[0].filename, prod_bk.filename,
        "同一環境への通常復元では元のバックアップ履歴を保つべきです"
    );
    restored_prod.close().await;

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn same_container_path_clone_uses_separate_deploy_namespace_and_missing_deploy_id_refuses_rotation() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_same_path_clone_deploy_{}",
        rand::random::<u64>()
    ));
    let shared_backups = base.join("shared_backups");
    std::fs::create_dir_all(&shared_backups).unwrap();
    // コンテナ内の同一DBパス (/data/seiryokuzu.db 相当) を本番・ステージングで共有する状況を模擬
    let data = base.join("data");
    let same_container_db = data.join("seiryokuzu.db");

    // 1) 本番環境 (deploy_id = prod-env) でバックアップと一時ファイルを作成
    let prod_pool = init_container_db(&same_container_db).await;
    let prod_bk = create_timestamped_backup_with_deploy_id(
        &prod_pool,
        &shared_backups,
        5,
        Some("prod-env"),
    )
    .await
    .unwrap()
    .backup;
    let owner_id = load_backup_owner_id(&prod_pool).await.unwrap().unwrap();
    let prod_ns = backup_namespace_tag_for_deploy(&owner_id, "prod-env", &same_container_db);
    let prod_tmp = shared_backups.join(format!(
        ".seiryokuzu_backup_{prod_ns}_20260101_000000_000.db.tmp.88888.1"
    ));
    std::fs::write(&prod_tmp, b"prod-tmp").unwrap();
    prod_pool.close().await;

    // 2) 同じ DB パスへバックアップを複製し、別環境 (deploy_id = staging-env) として稼働
    replace_live_db_dir(&data).await;
    let source = shared_backups.join(&prod_bk.filename);
    std::fs::copy(&source, &same_container_db).unwrap_or_else(|e| {
        panic!(
            "DB 複製失敗 ({} -> {}): {e}",
            source.display(),
            same_container_db.display()
        )
    });
    let staging_pool = init_container_db(&same_container_db).await;
    let staging_owner = load_backup_owner_id(&staging_pool).await.unwrap().unwrap();
    assert_eq!(owner_id, staging_owner);

    // 同じ DB パス・同じ owner_id でもデプロイ識別子が異なるため、一覧・一時掃除・整理が互いに干渉しない
    assert!(
        list_backups_for_owner(
            &shared_backups,
            &same_container_db,
            &staging_owner,
            Some("staging-env"),
        )
        .unwrap()
        .is_empty(),
        "同じコンテナ内パスを使う別環境の複製DBは元環境の一覧を取り込んではいけません"
    );
    cleanup_stale_backup_temps_on_startup_for_owner(
        &shared_backups,
        &same_container_db,
        &staging_owner,
        Some("staging-env"),
    );
    assert!(
        prod_tmp.exists(),
        "別環境の複製DBの一時掃除が元環境の一時ファイルを消してはいけません"
    );

    let _st1 = create_timestamped_backup_with_deploy_id(
        &staging_pool,
        &shared_backups,
        1,
        Some("staging-env"),
    )
    .await
    .unwrap();
    let st2 = create_timestamped_backup_with_deploy_id(
        &staging_pool,
        &shared_backups,
        1,
        Some("staging-env"),
    )
    .await
    .unwrap()
    .backup;
    assert!(
        shared_backups.join(&prod_bk.filename).exists(),
        "別環境の複製DBの整理が元環境のバックアップを消してはいけません"
    );
    let staging_list = list_backups_for_owner(
        &shared_backups,
        &same_container_db,
        &staging_owner,
        Some("staging-env"),
    )
    .unwrap();
    assert_eq!(staging_list.len(), 1);
    assert_eq!(staging_list[0].filename, st2.filename);

    // 3) 環境を識別できない（.seiryokuzu_deploy_id 未作成かつ明示指定なし）場合は一覧空・整理拒否・他環境ファイル保護
    let deploy_file = same_container_db.parent().unwrap().join(".seiryokuzu_deploy_id");
    let _ = std::fs::remove_file(&deploy_file);
    assert!(
        list_backups_for_owner(&shared_backups, &same_container_db, &staging_owner, None)
            .unwrap()
            .is_empty()
    );
    let rot_err = rotate_backups_for_owner(
        &shared_backups,
        &same_container_db,
        &staging_owner,
        None,
        1,
        None,
    );
    assert!(
        rot_err.is_err(),
        "環境を識別できない場合は世代整理を中止するべきです"
    );
    assert!(shared_backups.join(&prod_bk.filename).exists());
    assert!(shared_backups.join(&st2.filename).exists());
    assert!(prod_tmp.exists());

    // 4) 元の本番環境 (deploy_id = prod-env) へ戻せば元の履歴がそのまま維持される
    let prod_list = list_backups_for_owner(
        &shared_backups,
        &same_container_db,
        &owner_id,
        Some("prod-env"),
    )
    .unwrap();
    assert_eq!(prod_list.len(), 1);
    assert_eq!(prod_list[0].filename, prod_bk.filename);

    staging_pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn backup_sync_failures_abort_before_deleting_old_copies() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_sync_order_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 初回バックアップを正常作成
    let first = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap();
    assert!(first.rotation_warning.is_none());
    let first_path = backup_dir.join(&first.backup.filename);
    assert!(first_path.exists());

    // 1) pending 保護記録の親ディレクトリ同期失敗（0回目）→ コピー公開・旧コピー削除へ進まない
    inject_dir_sync_failure_on_nth_call(&backup_dir, 0);
    let err_pending = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap_err();
    assert!(err_pending.contains("親ディレクトリ同期失敗"), "{err_pending}");
    assert!(first_path.exists(), "pending 同期失敗で旧コピーが消されてはいけません");

    // 2) 公開直前の一時 snapshot.db 本体の sync_all 失敗 → 未公開のままエラーになり新しい公開済みコピーが増えず旧コピーが消えない
    let snapshot_sync_fail = inject_next_pre_publish_snapshot_sync_failure(&backup_dir);
    let err_file_sync =
        create_timestamped_backup_with_shutdown_classified(&pool, &backup_dir, 1, None, None)
            .await
            .unwrap_err();
    assert!(
        matches!(err_file_sync, BackupCreateError::PrePublish(_)),
        "公開直前の本体同期失敗は公開前失敗 (PrePublish) であるべきです: {err_file_sync:?}"
    );
    let err_file_sync_msg = err_file_sync.into_message();
    assert!(
        err_file_sync_msg.contains("ファイル同期失敗"),
        "{err_file_sync_msg}"
    );
    let synced_snapshot_path = snapshot_sync_fail
        .triggered_path()
        .expect("公開直前の一時 snapshot.db 本体の同期段階に到達しているべきです");
    assert_eq!(
        synced_snapshot_path.file_name().and_then(|n| n.to_str()),
        Some("snapshot.db"),
        "pending 保護記録ではなく一時 snapshot.db 本体の同期に注入されるべきです: {}",
        synced_snapshot_path.display()
    );
    assert!(
        synced_snapshot_path.starts_with(&backup_dir)
            && synced_snapshot_path.parent() != Some(backup_dir.as_path()),
        "一時ステージディレクトリ配下の snapshot.db を同期しているべきです: {}",
        synced_snapshot_path.display()
    );
    drop(snapshot_sync_fail);
    let backups_after_file_sync = list_backups(&backup_dir).unwrap();
    assert_eq!(
        backups_after_file_sync.len(),
        1,
        "公開前の本体同期失敗で新しい公開済みコピーが増えてはいけません: {backups_after_file_sync:?}"
    );
    assert_eq!(backups_after_file_sync[0].filename, first.backup.filename);
    assert!(first_path.exists(), "本体同期失敗で旧コピーが消されてはいけません");

    // 3) コピー公開リネーム後の親ディレクトリ同期失敗（1回目）→ 旧コピーが消えず、保護状態は未確定のまま
    inject_dir_sync_failure_on_nth_call(&backup_dir, 1);
    let err_publish_sync = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap_err();
    assert!(
        err_publish_sync.contains("親ディレクトリ同期失敗"),
        "{err_publish_sync}"
    );
    assert!(first_path.exists(), "公開後の親ディレクトリ同期失敗で旧コピーが消されてはいけません");
    let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
    let state_err =
        load_committed_protected_backup_filename(&backup_dir, &db_path, &owner_id, None)
            .unwrap_err();
    assert!(state_err.contains("未確定"), "{state_err}");

    // 4) committed 保護記録の親ディレクトリ同期失敗（2回目）→ 警告を返して旧コピーを削除しない
    inject_dir_sync_failure_on_nth_call(&backup_dir, 2);
    let commit_sync_fail = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap();
    let warn = commit_sync_fail
        .rotation_warning
        .as_deref()
        .expect("committed 親ディレクトリ同期失敗時は警告が返るべきです");
    assert!(warn.contains("親ディレクトリ同期失敗"), "{warn}");
    assert_eq!(
        commit_sync_fail.partial_reason,
        Some(BackupPartialReason::ProtectionCommitFailed)
    );
    assert!(
        !commit_sync_fail.can_retry_rotation(),
        "保護情報確定失敗時は整理のみ再試行不可として区別するべきです"
    );
    assert!(first_path.exists(), "committed 同期失敗で旧コピーが消されてはいけません");
    assert!(backup_dir.join(&commit_sync_fail.backup.filename).exists());

    // 5) 新規作成する保存先階層の永続化確認:
    // 直親より上 (grandparent) で連続して同期失敗を注入してもコピーを確定せず、
    // 復旧後は Unix なら正常確定・整理へ進み、Windows では新規作成保存先の確定扱い・自動削除を止めて理由を表示すること
    let nested_root = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_nested_root_{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&nested_root).unwrap();
    let grandparent = nested_root.join("nested_gp");
    let new_nested_parent = grandparent.join("nested_new");
    let new_nested_backup_dir = new_nested_parent.join("backups");
    inject_dir_sync_failure_on_nth_call(&grandparent, 0);
    let err_new_dir_1 = create_timestamped_backup(&pool, &new_nested_backup_dir, 1)
        .await
        .unwrap_err();
    assert!(
        err_new_dir_1.contains("親ディレクトリ同期失敗"),
        "{err_new_dir_1}"
    );
    assert!(
        new_nested_backup_dir.exists(),
        "ディレクトリ作成自体は済んでいる前提です"
    );
    assert!(list_backups(&new_nested_backup_dir).unwrap().is_empty());

    // 2回目: 直親より上の grandparent が未同期のまま残っているため再確認され、連続失敗で止まること
    inject_dir_sync_failure_on_nth_call(&grandparent, 0);
    let err_new_dir_2 = create_timestamped_backup(&pool, &new_nested_backup_dir, 1)
        .await
        .unwrap_err();
    assert!(
        err_new_dir_2.contains("親ディレクトリ同期失敗"),
        "{err_new_dir_2}"
    );
    assert!(
        list_backups(&new_nested_backup_dir).unwrap().is_empty(),
        "直親より上の連続した親同期失敗中はコピーを確定してはいけません"
    );

    // 3回目: 同期失敗注入の復旧後
    let recovered = create_timestamped_backup(&pool, &new_nested_backup_dir, 1)
        .await
        .expect("同期失敗復旧後はバックアップ作成が返るべきです");
    assert!(new_nested_backup_dir.join(&recovered.backup.filename).exists());
    #[cfg(unix)]
    assert!(
        recovered.rotation_warning.is_none(),
        "Unix では新規保存先階層の fsync 復旧後に正常確定・整理へ進めるべきです"
    );
    #[cfg(windows)]
    {
        assert_eq!(
            recovered.partial_reason,
            Some(BackupPartialReason::ProtectionCommitFailed),
            "Windows では新規作成保存先の永続化を保証できないため確定扱い・自動削除を止めるべきです"
        );
        let warn = recovered.rotation_warning.as_deref().unwrap_or("");
        assert!(warn.contains("事前作成した別の保存先へ切り替え"), "{warn}");
    }

    // 5-b) 以前同期した（または既設の）親ディレクトリに新しい子ディレクトリを追加した時点で、
    // 親の同期済み扱いが無効化され、親が再び同期確認されること
    let shared_parent = nested_root.join("reused_parent");
    let child1 = shared_parent.join("child1");
    std::fs::create_dir_all(&child1).unwrap();
    let _c1 = create_timestamped_backup(&pool, &child1, 1).await.unwrap();
    let child2 = shared_parent.join("child2");
    inject_dir_sync_failure_on_nth_call(&shared_parent, 0);
    let err_child2 = create_timestamped_backup(&pool, &child2, 1)
        .await
        .unwrap_err();
    assert!(
        err_child2.contains("親ディレクトリ同期失敗"),
        "既設・既同期の親に新しい子を追加した時点で親が再同期されるべきです: {err_child2}"
    );

    // 6) 保護記録を読み直して削除する経路でも、保護記録自身の永続化再確認に失敗したら旧コピーを削除せず、
    // 元の確定記録を保持したまま次の整理だけの再試行で成功すること
    let fresh = create_timestamped_backup(&pool, &backup_dir, 2)
        .await
        .unwrap();
    assert!(fresh.rotation_warning.is_none());
    let extra_old = backup_dir.join(format!(
        "seiryokuzu_backup_{}_20180101_000000_000.db",
        backup_namespace_tag(&owner_id, &db_path)
    ));
    std::fs::write(&extra_old, b"keep-when-resync-fails").unwrap();
    inject_dir_sync_failure_on_nth_call(&backup_dir, 0);
    let rot_sync_err =
        rotate_backups_with_committed_protection(&backup_dir, &db_path, &owner_id, None, 1)
            .unwrap_err();
    assert!(rot_sync_err.contains("同期失敗"), "{rot_sync_err}");
    assert!(
        extra_old.exists(),
        "保護記録読み直し後の永続化確認失敗時は旧コピーを削除してはいけません"
    );
    // 元の確定記録が失われず維持されており、次の整理だけの再試行で成功すること
    let kept_committed =
        load_committed_protected_backup_filename(&backup_dir, &db_path, &owner_id, None)
            .unwrap()
            .expect("再確認失敗後も元の確定記録が維持されるべきです");
    assert_eq!(kept_committed, fresh.backup.filename);
    let (prot_after_retry, deleted_after_retry) =
        rotate_backups_with_committed_protection(&backup_dir, &db_path, &owner_id, None, 1)
            .expect("元の確定記録が保たれているため次の整理だけの再試行で成功するべきです");
    assert_eq!(prot_after_retry, fresh.backup.filename);
    assert!(deleted_after_retry >= 1);
    assert!(!extra_old.exists());

    pool.close().await;
    let _ = std::fs::remove_dir_all(&nested_root);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn ensure_deploy_id_atomic_publish_handles_concurrency_leftover_tmp_and_corrupt_existing() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_deploy_id_atomic_{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let db_path = base.join("main.db");

    // 1) 作成中断で残った一時ファイル残骸があっても最終名は汚染されず正常に並行作成できる
    let leftover_tmp = base.join(".seiryokuzu_deploy_id.tmp.99999.1");
    std::fs::write(&leftover_tmp, b"").unwrap();

    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let b = std::sync::Arc::clone(&barrier);
        let p = db_path.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            ensure_deploy_id(&p, None).unwrap()
        }));
    }
    let ids: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let expected = &ids[0];
    assert_eq!(expected.len(), 12);
    assert!(
        ids.iter().all(|id| id == expected),
        "並行作成時は全員が同じ確定済みデプロイIDを取得するべきです: {ids:?}"
    );
    let id_file = base.join(".seiryokuzu_deploy_id");
    assert_eq!(std::fs::read_to_string(&id_file).unwrap().trim(), expected);

    // 新規の一時ファイルが残っていないこと（手動配置した leftover_tmp のみ）
    let remaining_tmps: Vec<String> = std::fs::read_dir(&base)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".seiryokuzu_deploy_id.tmp."))
        .collect();
    assert_eq!(remaining_tmps, vec![".seiryokuzu_deploy_id.tmp.99999.1"]);

    // 2) 既存の異常なデプロイIDファイル（空ファイルや不正値）は自動で置き換えずエラーにする
    std::fs::write(&id_file, b"").unwrap();
    let err_empty = ensure_deploy_id(&db_path, None).unwrap_err();
    assert!(err_empty.contains("形式が不正"), "{err_empty}");
    assert_eq!(std::fs::read_to_string(&id_file).unwrap(), "");

    std::fs::write(&id_file, b"corrupt-id!").unwrap();
    let err_corrupt = ensure_deploy_id(&db_path, None).unwrap_err();
    assert!(err_corrupt.contains("形式が不正"), "{err_corrupt}");
    assert_eq!(std::fs::read_to_string(&id_file).unwrap(), "corrupt-id!");

    // 3) 親ディレクトリ同期失敗時は未同期の ID を採用せずエラーを返し、再試行時に同期完了して同じ ID を返す
    std::fs::remove_file(&id_file).unwrap();
    inject_dir_sync_failure_on_nth_call(&base, 0);
    let sync_err = ensure_deploy_id(&db_path, None).unwrap_err();
    assert!(sync_err.contains("親ディレクトリ同期失敗"), "{sync_err}");
    let published_before_retry = std::fs::read_to_string(&id_file).unwrap().trim().to_string();
    assert_eq!(published_before_retry.len(), 12);
    // 再試行時は既存ファイルを上書きせず同期を完了させて同じ ID を返す
    let confirmed = ensure_deploy_id(&db_path, None).unwrap();
    assert_eq!(confirmed, published_before_retry);

    // 4) 明示デプロイ ID はファイル状態や同期に依存せずそのまま返ること
    assert_eq!(
        ensure_deploy_id(&db_path, Some("explicit-env-id")).unwrap(),
        "explicit-env-id"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn namespace_backup_lock_serializes_creation_and_rotation_across_handles() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_ns_ipc_lock_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");

    // 擬似的に2つの独立したプール（二重起動プロセス相当）から同じ DB・保存先を使う
    let pool_a = init_db(&db_path).await.unwrap();
    let pool_b = init_db(&db_path).await.unwrap();
    let first = create_timestamped_backup(&pool_a, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = load_backup_owner_id(&pool_a).await.unwrap().unwrap();
    let ns_tag = backup_namespace_tag(&owner_id, &db_path);
    let excess_old = backup_dir.join(format!("seiryokuzu_backup_{ns_tag}_20200101_000000_000.db"));
    std::fs::write(&excess_old, b"old-excess").unwrap();

    // 1) 別ハンドルで名前空間排他ロックを保持している間は、整理タスクが完了しないこと
    let external_lock = acquire_namespace_backup_lock(&backup_dir, &ns_tag).unwrap();
    let dir_rot = backup_dir.clone();
    let db_rot = db_path.clone();
    let owner_rot = owner_id.clone();
    let mut rot_handle = tokio::task::spawn_blocking(move || {
        rotate_backups_with_committed_protection(&dir_rot, &db_rot, &owner_rot, None, 1)
    });
    tokio::select! {
        res = &mut rot_handle => panic!("プロセス間ロック保持中に整理が完了してはいけません: {res:?}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(80)) => {}
    }
    assert!(excess_old.exists(), "ロック解放前に旧ファイルが削除されてはいけません");
    drop(external_lock);
    let (protected, deleted) = rot_handle.await.unwrap().unwrap();
    assert_eq!(protected, first.filename);
    assert_eq!(deleted, 1);
    assert!(!excess_old.exists());

    // 2) 再度ロック保持中に新規作成を起動しても、解放されるまで待機し、解放後に正常完了すること
    let external_lock2 = acquire_namespace_backup_lock(&backup_dir, &ns_tag).unwrap();
    let pool_for_create = pool_b.clone();
    let dir_for_create = backup_dir.clone();
    let mut create_handle = tokio::spawn(async move {
        create_timestamped_backup(&pool_for_create, &dir_for_create, 1).await
    });
    tokio::select! {
        res = &mut create_handle => panic!("プロセス間ロック保持中に作成が完了してはいけません: {res:?}"),
        _ = tokio::time::sleep(std::time::Duration::from_millis(80)) => {}
    }
    drop(external_lock2);
    let created2 = create_handle.await.unwrap().unwrap();
    assert!(created2.rotation_warning.is_none());

    // 3) 作成と整理を並行実行しても、確定済み保護ファイルが削除されず必ず残ること
    let (res_create, res_rotate) = tokio::join!(
        create_timestamped_backup(&pool_a, &backup_dir, 1),
        tokio::task::spawn_blocking({
            let dir = backup_dir.clone();
            let db = db_path.clone();
            let owner = owner_id.clone();
            move || rotate_backups_with_committed_protection(&dir, &db, &owner, None, 1)
        })
    );
    let outcome = res_create.unwrap();
    assert!(outcome.rotation_warning.is_none());
    res_rotate.unwrap().unwrap();

    let committed =
        load_committed_protected_backup_filename(&backup_dir, &db_path, &owner_id, None)
            .unwrap()
            .unwrap();
    let remaining = list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].filename, committed);
    assert!(backup_dir.join(&committed).exists());

    pool_a.close().await;
    pool_b.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unverified_legacy_backups_include_path_only_tag_and_sort_by_timestamp_and_seq_desc() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_legacy_sort_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 現行形式のバックアップを1件作成（unverified_legacy には含まれない）
    let current = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
    let deploy = ensure_deploy_id(&db_path, None).unwrap();
    let tag = super::super::backup::compute_scope_id_from_deploy_id(&deploy, &db_path);
    assert!(is_managed_backup_filename(&format!("seiryokuzu_backup_{tag}_20240101_000000_000.db")));
    let old = format!("seiryokuzu_backup_{tag}_20240101_000000_000.db");
    std::fs::write(backup_dir.join(&old), b"legacy").unwrap();
    let (legacy, warning) = list_unverified_legacy_backups(&backup_dir, &db_path, Some(&owner_id), None).unwrap();
    assert!(warning.is_none());
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].filename, old);
    rotate_backups_for_owner(&backup_dir, &db_path, &owner_id, None, 1, Some(&current.filename)).unwrap();
    assert_eq!(std::fs::read(backup_dir.join(&old)).unwrap(), b"legacy");
    std::fs::remove_file(backup_dir.join(&old)).unwrap();
    let path_tag = legacy_path_only_tag(&db_path);

    // 旧形式（パス単独タグ・DB内ID単独タグ・タグなし）を、ファイル名辞書順と日時・連番順が逆転するように配置する
    let f_legacy_latest = format!("seiryokuzu_backup_{tag}_20260502_000000_000.db");
    let f_legacy_seq10 = format!("seiryokuzu_backup_{tag}_20260501_120000_000_10.db");
    let f_untagged_seq9 = "seiryokuzu_backup_20260501_120000_000_09.db".to_string();
    let f_newest_seq2 = format!("seiryokuzu_backup_{path_tag}_20260501_120000_000_02.db");
    let f_mid_seq1 = "seiryokuzu_backup_20260501_120000_000_01.db".to_string();
    let f_mid_seq0 = format!("seiryokuzu_backup_{owner_id}_20260501_120000_000.db");
    let f_oldest_path = format!("seiryokuzu_backup_{path_tag}_20240101_000000_000.db");
    let f_other_env = "seiryokuzu_backup_deadbeefcafe_20290101_000000_000.db".to_string();

    for name in [
        &f_legacy_latest,
        &f_legacy_seq10,
        &f_untagged_seq9,
        &f_newest_seq2,
        &f_mid_seq1,
        &f_mid_seq0,
        &f_oldest_path,
        &f_other_env,
    ] {
        std::fs::write(backup_dir.join(name), b"legacy").unwrap();
    }

    let (legacy_list, _) =
        list_unverified_legacy_backups(&backup_dir, &db_path, Some(&owner_id), None).unwrap();
    let names: Vec<String> = legacy_list.into_iter().map(|b| b.filename).collect();
    assert_eq!(
        names,
        vec![
            f_legacy_latest.clone(),
            f_legacy_seq10.clone(),
            f_untagged_seq9.clone(),
            f_newest_seq2.clone(),
            f_mid_seq1.clone(),
            f_mid_seq0.clone(),
            f_oldest_path.clone(),
        ],
        "パス単独タグを含め、形式をまたいで日時・連番の降順に並ぶべきです"
    );
    assert!(!names.contains(&current.filename));
    assert!(!names.contains(&f_other_env));

    // 整理を実行しても帰属未確認の旧形式は自動移動・削除されないこと
    let (_prot, deleted) =
        rotate_backups_with_committed_protection(&backup_dir, &db_path, &owner_id, None, 1)
            .unwrap();
    assert_eq!(deleted, 0);
    for name in names.iter().chain(std::iter::once(&f_other_env)) {
        assert!(backup_dir.join(name).exists(), "{name} が自動削除されてはいけません");
    }

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn startup_temp_cleanup_skips_without_blocking_when_namespace_lock_is_held() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_startup_cleanup_lock_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();
    let owner_id = ensure_backup_owner_id(&pool).await.unwrap();
    let ns_tag = backup_namespace_tag(&owner_id, &db_path);

    // 先行プロセスがバックアップ作成中で名前空間ロックと一時ファイルを保持している状態を模擬
    let held_lock = acquire_namespace_backup_lock(&backup_dir, &ns_tag).unwrap();
    let in_progress_tmp = backup_dir.join(format!(
        ".seiryokuzu_backup_{ns_tag}_20260601_000000_000.db.tmp.42424.1"
    ));
    std::fs::write(&in_progress_tmp, b"in-progress-copy").unwrap();

    // 起動時掃除はロック待ちでブロックせずスキップし、作成中の一時ファイルに触らないこと
    let dir_c = backup_dir.clone();
    let db_c = db_path.clone();
    let owner_c = owner_id.clone();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::task::spawn_blocking(move || {
            cleanup_stale_backup_temps_on_startup_for_owner(&dir_c, &db_c, &owner_c, None);
        }),
    )
    .await
    .expect("起動時掃除がロック待ちでブロックしてはいけません")
    .unwrap();
    assert!(
        in_progress_tmp.exists(),
        "先行プロセスがロック保持中の作成中一時ファイルを削除してはいけません"
    );

    // ロック解放後の起動時掃除では残骸一時ファイルが削除されること
    drop(held_lock);
    cleanup_stale_backup_temps_on_startup_for_owner(&backup_dir, &db_path, &owner_id, None);
    assert!(
        !in_progress_tmp.exists(),
        "ロック解放後の起動時掃除では残骸一時ファイルが削除されるべきです"
    );

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn namespace_backup_lock_aborts_on_shutdown_and_timeout_without_altering_protected_state() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_lock_shutdown_timeout_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 初回バックアップを作成し、確定済み保護名と余剰旧世代を用意する
    let first = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
    let ns_tag = backup_namespace_tag(&owner_id, &db_path);
    let excess_old = backup_dir.join(format!("seiryokuzu_backup_{ns_tag}_20200101_000000_000.db"));
    std::fs::write(&excess_old, b"keep-on-shutdown").unwrap();

    // 他プロセス相当で名前空間ロックを保持し続ける
    let external_lock = acquire_namespace_backup_lock(&backup_dir, &ns_tag).unwrap();

    // 1) 短いタイムアウトで待機が打ち切られること
    let timeout_err = acquire_namespace_backup_lock_with_shutdown(
        &backup_dir,
        &ns_tag,
        std::time::Duration::from_millis(80),
        None,
    )
    .err()
    .expect("他プロセスがロック保持中ならタイムアウトエラーになるべきです");
    assert!(timeout_err.contains("タイムアウト"), "{timeout_err}");

    // 2) シャットダウン通知でロック待ち中の作成・整理がいずれも即座に中断し、確定済み保護名も旧ファイルも変わらないこと
    let (stx, srx) = tokio::sync::watch::channel(false);
    let pool_for_create = pool.clone();
    let dir_for_create = backup_dir.clone();
    let srx_create = srx.clone();
    let create_task = tokio::spawn(async move {
        create_timestamped_backup_with_shutdown(
            &pool_for_create,
            &dir_for_create,
            1,
            None,
            Some(&srx_create),
        )
        .await
    });
    let dir_for_rot = backup_dir.clone();
    let db_for_rot = db_path.clone();
    let owner_for_rot = owner_id.clone();
    let srx_rot = srx.clone();
    let rotate_task = tokio::task::spawn_blocking(move || {
        rotate_backups_with_committed_protection_with_shutdown(
            &dir_for_rot,
            &db_for_rot,
            &owner_for_rot,
            None,
            1,
            Some(&srx_rot),
        )
    });

    // ロックを解放しないままシャットダウンを通知する
    stx.send(true).unwrap();

    let create_res = tokio::time::timeout(std::time::Duration::from_secs(2), create_task)
        .await
        .expect("シャットダウン通知でバックアップ作成のロック待ちが終了するはずです")
        .unwrap();
    assert!(
        create_res.unwrap_err().contains("シャットダウン"),
        "シャットダウン中断エラーが返るべきです"
    );

    let rotate_res = tokio::time::timeout(std::time::Duration::from_secs(2), rotate_task)
        .await
        .expect("シャットダウン通知で整理のロック待ちが終了するはずです")
        .unwrap();
    assert!(
        rotate_res.unwrap_err().contains("シャットダウン"),
        "シャットダウン中断エラーが返るべきです"
    );

    drop(external_lock);

    // 確定済み保護名が書き換わっておらず、旧ファイルも削除されていないこと
    let protected =
        load_committed_protected_backup_filename(&backup_dir, &db_path, &owner_id, None)
            .unwrap()
            .unwrap();
    assert_eq!(
        protected, first.filename,
        "停止要求後のロック待ち中断で確定済み保護名が書き換わってはいけません"
    );
    assert!(excess_old.exists(), "停止要求後に旧ファイルが削除されてはいけません");

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(windows)]
#[test]
fn windows_long_path_backup_publish_succeeds() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_longpath_{}",
        rand::random::<u64>()
    ));
    // MAX_PATH (260文字) を超える深いディレクトリを作成する
    let mut deep_dir = base.clone();
    for i in 0..8 {
        deep_dir = deep_dir.join(format!("long_segment_{i:02}_0123456789abcdef0123456789"));
    }
    assert!(
        deep_dir.to_string_lossy().len() > 260,
        "260文字超のパスで検証する必要があります: len={}",
        deep_dir.to_string_lossy().len()
    );
    std::fs::create_dir_all(&deep_dir).unwrap();

    // 標準ファイル操作で作成した一時ファイルを MoveFileExW(WRITE_THROUGH) で公開リネームできること
    let src1 = deep_dir.join("backup_tmp_1.db");
    let dst = deep_dir.join("backup_final.db");
    std::fs::write(&src1, b"payload-v1").unwrap();
    durable_rename(&src1, &dst, false).expect("長いパスでの初回公開リネームが成功するべきです");
    assert_eq!(std::fs::read(&dst).unwrap(), b"payload-v1");
    assert!(!src1.exists());

    // replace_existing=false では既存ファイルを上書きしないこと
    let src2 = deep_dir.join("backup_tmp_2.db");
    std::fs::write(&src2, b"payload-v2").unwrap();
    assert!(
        durable_rename(&src2, &dst, false).is_err(),
        "長いパスでも replace_existing=false は既存ファイルを上書きしてはいけません"
    );
    assert_eq!(std::fs::read(&dst).unwrap(), b"payload-v1");

    // replace_existing=true では原子的に上書き公開できること
    durable_rename(&src2, &dst, true).expect("長いパスでの上書き公開リネームが成功するべきです");
    assert_eq!(std::fs::read(&dst).unwrap(), b"payload-v2");

    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn deploy_id_lock_aborts_on_shutdown_and_startup_cleanup_skips_without_blocking() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_deploy_lock_shutdown_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 初回バックアップを作成してデプロイIDと保護記録を確立する
    let first = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = load_backup_owner_id(&pool).await.unwrap().unwrap();
    let ns_tag = backup_namespace_tag(&owner_id, &db_path);
    let in_progress_tmp = backup_dir.join(format!(
        ".seiryokuzu_backup_{ns_tag}_20260701_000000_000.db.tmp.55555.1"
    ));
    std::fs::write(&in_progress_tmp, b"tmp-protected-by-deploy-lock").unwrap();

    // デプロイIDロックファイル (.seiryokuzu_deploy_id.lock) を別ハンドルで保持する
    let deploy_lock_path = base.join(".seiryokuzu_deploy_id.lock");
    let deploy_lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&deploy_lock_path)
        .unwrap();
    deploy_lock_file.lock().unwrap();

    // 1) 起動時一時ファイル掃除はデプロイIDロック競合中でも待たずにスキップし、一時ファイルを消さないこと
    let dir_c = backup_dir.clone();
    let db_c = db_path.clone();
    let owner_c = owner_id.clone();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::task::spawn_blocking(move || {
            cleanup_stale_backup_temps_on_startup_for_owner(&dir_c, &db_c, &owner_c, None);
        }),
    )
    .await
    .expect("デプロイIDロック競合中に起動時掃除がブロックしてはいけません")
    .unwrap();
    assert!(in_progress_tmp.exists());

    // 2) デプロイIDロックを保持したまま作成・整理の両方が実際にロック競合 (WouldBlock) を観測してから
    //    停止通知を送り、ロック保持中のまま短時間で中断することを決定的に検証する
    let contention_watch = LockContentionWatchGuard::register(&deploy_lock_path);
    let (stx, srx) = tokio::sync::watch::channel(false);
    let pool_create = pool.clone();
    let dir_create = backup_dir.clone();
    let srx_create = srx.clone();
    let create_task = tokio::spawn(async move {
        create_timestamped_backup_with_shutdown(
            &pool_create,
            &dir_create,
            1,
            None,
            Some(&srx_create),
        )
        .await
    });
    let dir_rot = backup_dir.clone();
    let db_rot = db_path.clone();
    let owner_rot = owner_id.clone();
    let srx_rot = srx.clone();
    let rotate_task = tokio::task::spawn_blocking(move || {
        rotate_backups_with_committed_protection_with_shutdown(
            &dir_rot,
            &db_rot,
            &owner_rot,
            None,
            1,
            Some(&srx_rot),
        )
    });

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        contention_watch.wait_until_waiters(2),
    )
    .await
    .expect("作成・整理の両方がデプロイIDロック競合を観測するはずです");
    assert!(
        !create_task.is_finished() && !rotate_task.is_finished(),
        "停止通知前に作成・整理タスクが終了してはいけません"
    );

    stx.send(true).unwrap();

    let create_err = tokio::time::timeout(std::time::Duration::from_secs(2), create_task)
        .await
        .expect("デプロイIDロック待ちの作成タスクが停止通知で中断するはずです")
        .unwrap()
        .unwrap_err();
    assert!(create_err.contains("シャットダウン"), "{create_err}");

    let rotate_err = tokio::time::timeout(std::time::Duration::from_secs(2), rotate_task)
        .await
        .expect("デプロイIDロック待ちの整理タスクが停止通知で中断するはずです")
        .unwrap()
        .unwrap_err();
    assert!(rotate_err.contains("シャットダウン"), "{rotate_err}");

    drop(contention_watch);
    drop(deploy_lock_file);
    assert!(backup_dir.join(&first.filename).exists());

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unsynced_dir_marker_survives_partial_creation_and_isolates_preexisting_sibling() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_unsynced_marker_persist_{}",
        rand::random::<u64>()
    ));
    let shared_parent = base.join("shared_parent");
    let preexisting_sibling = shared_parent.join("preexisting_sibling");
    std::fs::create_dir_all(&preexisting_sibling).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 1) 作成途中で失敗する階層（shared_parent/partial_a/blocker_file/leaf）を試行し、
    //    途中まで作成された shared_parent/partial_a に永続未同期マーカーが残ることを確認する
    let partial_a = shared_parent.join("partial_a");
    let blocker = partial_a.join("blocker_file");
    std::fs::create_dir_all(&partial_a).unwrap();
    // partial_a をアプリが作成した状況を再現するため、さらに未存在の子 partial_b の下に blocker を置く
    let partial_root = shared_parent.join("app_root");
    let partial_mid = partial_root.join("mid");
    let blocked_target = partial_mid.join("leaf");
    // まず partial_root/mid を通常ファイルにして app_root だけ作成→mid で失敗させる
    std::fs::create_dir_all(&partial_root).unwrap();
    std::fs::remove_dir_all(&partial_root).unwrap();
    // 直接 blocker を置く代わりに、app_root/mid/leaf の作成途中の失敗を再現:
    // app_root をアプリ作成させるため、親のない場所の既存ファイル collision を使う
    let _ = std::fs::write(&blocker, b"not-a-dir").unwrap();
    let partial_err = create_timestamped_backup(&pool, &blocker.join("leaf"), 1)
        .await
        .unwrap_err();
    assert!(
        partial_err.contains("ディレクトリ作成失敗")
            || partial_err.contains("ディレクトリではありません"),
        "{partial_err}"
    );
    let _ = std::fs::remove_dir_all(&partial_a);

    // 2) 未確認の子ディレクトリ (shared_parent/unconfirmed_child/nested) をアプリに作成させる
    let unconfirmed_child = shared_parent.join("unconfirmed_child");
    let unconfirmed_nested = unconfirmed_child.join("nested");
    let child_outcome = create_timestamped_backup(&pool, &unconfirmed_nested, 1)
        .await
        .unwrap();
    #[cfg(windows)]
    {
        assert_eq!(
            child_outcome.partial_reason,
            Some(BackupPartialReason::ProtectionCommitFailed),
            "Windows でアプリが新規作成した保存先は確定扱いしてはならず警告を返すはずです"
        );
        assert!(
            unconfirmed_child.join(crate::db::UNSYNCED_DIR_MARKER).exists(),
            "アプリ作成の中間階層に永続未同期マーカーが残るべきです"
        );
        assert!(
            unconfirmed_nested.join(crate::db::UNSYNCED_DIR_MARKER).exists(),
            "アプリ作成の末端階層に永続未同期マーカーが残るべきです"
        );
        assert!(
            !shared_parent.join(crate::db::UNSYNCED_DIR_MARKER).exists(),
            "運用側が事前作成した親ディレクトリに未同期マーカーを置いてはいけません"
        );

        // 再起動・別プロセス相当: インメモリ状態に依存せず、永続マーカーにより再度確定・整理を止めること
        let second_child = create_timestamped_backup(&pool, &unconfirmed_nested, 1)
            .await
            .unwrap();
        assert_eq!(
            second_child.partial_reason,
            Some(BackupPartialReason::ProtectionCommitFailed),
            "再試行でもアプリ作成済み階層を既設と誤認して確定扱いしてはいけません"
        );

        // 3) 同じ親にある既設の兄弟保存先 (shared_parent/preexisting_sibling) は
        //    未確認の子と混同されず、正常に作成・確定できること
        let sibling_outcome = create_timestamped_backup(&pool, &preexisting_sibling, 1)
            .await
            .unwrap();
        assert_eq!(
            sibling_outcome.partial_reason, None,
            "同じ親の既設兄弟保存先は未確認の子と混同されてはいけません"
        );
        assert!(sibling_outcome.rotation_warning.is_none());
    }
    #[cfg(not(windows))]
    {
        assert_eq!(child_outcome.partial_reason, None);
        assert!(!unconfirmed_child.join(crate::db::UNSYNCED_DIR_MARKER).exists());
        assert!(!unconfirmed_nested.join(crate::db::UNSYNCED_DIR_MARKER).exists());
        let sibling_outcome = create_timestamped_backup(&pool, &preexisting_sibling, 1)
            .await
            .unwrap();
        assert_eq!(sibling_outcome.partial_reason, None);
    }

    // 4) 作成途中失敗で親階層だけ作られたケース:
    //    ensure_private_dir_marking_unsynced が途中の階層を作った後に子で失敗しても、
    //    作成済み階層に永続マーカーが残り、ブロッカー除去後も既設と誤認しないこと
    let _ = blocked_target;
    let half_parent = shared_parent.join("half_created_parent");
    let half_child = half_parent.join("child_dir");
    // half_parent 作成時にマーカーが付くことを直接確認するため、half_parent/child_dir の親を先に作らせて失敗させる
    // （ここでは half_parent を ensure_private_dir_marking_unsynced で作成し、その下の通常ファイルに衝突させる）
    crate::db::ensure_private_dir_marking_unsynced(&half_parent).unwrap();
    assert!(half_parent.join(crate::db::UNSYNCED_DIR_MARKER).exists());
    std::fs::write(&half_child, b"blocker").unwrap();
    assert!(crate::db::ensure_private_dir_marking_unsynced(&half_child.join("leaf")).is_err());
    assert!(
        half_parent.join(crate::db::UNSYNCED_DIR_MARKER).exists(),
        "作成途中失敗後も作成済み祖先の未同期マーカーが失われてはいけません"
    );
    std::fs::remove_file(&half_child).unwrap();
    #[cfg(windows)]
    {
        let retry_half = create_timestamped_backup(&pool, &half_child, 1)
            .await
            .unwrap();
        assert_eq!(
            retry_half.partial_reason,
            Some(BackupPartialReason::ProtectionCommitFailed),
            "作成途中失敗の復旧後も未同期祖先を既設と誤認してはいけません"
        );
    }

    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test]
async fn unsynced_marker_verifies_provenance_refuses_foreign_or_active_db_and_publishes_atomically() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_unsynced_marker_verify_{}",
        rand::random::<u64>()
    ));
    let backup_dir = base.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = base.join("main.db");
    let pool = init_db(&db_path).await.unwrap();

    // 1) 由来不明の同名ファイル (.seiryokuzu_unsynced_dir) がある場合は削除せず衝突エラーで確定・整理を中止すること
    let foreign_marker = backup_dir.join(crate::db::UNSYNCED_DIR_MARKER);
    std::fs::write(&foreign_marker, b"user-important-file").unwrap();
    let foreign_err = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap_err();
    assert!(foreign_err.contains("衝突"), "{foreign_err}");
    assert_eq!(
        std::fs::read(&foreign_marker).unwrap(),
        b"user-important-file",
        "由来不明の同名ファイルを削除・上書きしてはいけません"
    );
    std::fs::remove_file(&foreign_marker).unwrap();

    // 2) 別ディレクトリ宛のマーカーをコピーした場合も対象不一致で衝突エラーとし、削除しないこと
    let other_dir = base.join("other_dir");
    crate::db::ensure_private_dir_marking_unsynced(&other_dir).unwrap();
    let other_marker_content =
        std::fs::read(other_dir.join(crate::db::UNSYNCED_DIR_MARKER)).unwrap();
    std::fs::write(&foreign_marker, &other_marker_content).unwrap();
    let wrong_target_err = create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap_err();
    assert!(wrong_target_err.contains("衝突"), "{wrong_target_err}");
    assert_eq!(
        std::fs::read(&foreign_marker).unwrap(),
        other_marker_content,
        "対象ディレクトリ不一致のファイルを削除してはいけません"
    );
    std::fs::remove_file(&foreign_marker).unwrap();

    // 3) マーカー作成・同期に失敗した場合は、マーカーなしの空ディレクトリを最終名で残さないこと
    let atomic_dir = base.join("atomic_new_dir");
    crate::db::inject_next_marker_write_failure(&atomic_dir);
    let write_fail_err = create_timestamped_backup(&pool, &atomic_dir, 1)
        .await
        .unwrap_err();
    assert!(
        write_fail_err.contains("未同期マーカー作成・同期失敗")
            || write_fail_err.contains("ディレクトリ作成失敗"),
        "{write_fail_err}"
    );
    assert!(
        !atomic_dir.exists(),
        "マーカー作成・同期失敗時にマーカーなしのディレクトリが最終名で残ってはいけません"
    );

    // 4) 稼働 DB 自身が `.seiryokuzu_unsynced_dir` という名前でも削除されず衝突エラーになること
    let tricky_dir = base.join("tricky_db_dir");
    std::fs::create_dir_all(&tricky_dir).unwrap();
    let tricky_db_path = tricky_dir.join(crate::db::UNSYNCED_DIR_MARKER);
    let tricky_pool = init_db(&tricky_db_path).await.unwrap();
    let tricky_backup_dir = tricky_dir.join("backups");
    std::fs::create_dir_all(&tricky_backup_dir).unwrap();
    let active_db_err = create_timestamped_backup(&tricky_pool, &tricky_backup_dir, 1)
        .await
        .unwrap_err();
    assert!(active_db_err.contains("衝突"), "{active_db_err}");
    assert!(
        tricky_db_path.exists(),
        "稼働中の DB ファイルを未同期マーカーと誤認して削除してはいけません"
    );

    // 5) 旧版が作成した 0 バイトの空マーカー (.seiryokuzu_unsynced_dir) が残っている場合:
    //    - 自動削除せず保持する
    //    - 定期バックアップの事前判定では旧版の可能性と保存先切替手順を案内して保留する
    //    - Windows では手動コピー自体を拒否せず作成しつつ、確定扱い・旧世代自動削除を止めて手順を表示する
    let legacy_dir = base.join("legacy_empty_marker_dir");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_marker = legacy_dir.join(crate::db::UNSYNCED_DIR_MARKER);
    std::fs::write(&legacy_marker, b"").unwrap();
    let precheck_err =
        crate::db::check_backup_dir_durability_before_auto_backup(&legacy_dir).unwrap_err();
    assert!(precheck_err.contains("旧版"), "{precheck_err}");
    assert!(precheck_err.contains("切り替え"), "{precheck_err}");
    #[cfg(windows)]
    {
        let manual = create_timestamped_backup(&pool, &legacy_dir, 1)
            .await
            .expect("Windows では旧版の空マーカーが残っていても手動コピー自体は作成できるべきです");
        assert_eq!(
            manual.partial_reason,
            Some(BackupPartialReason::ProtectionCommitFailed)
        );
        let warn = manual.rotation_warning.as_deref().unwrap_or("");
        assert!(warn.contains("旧版"), "{warn}");
        assert!(warn.contains("切り替え"), "{warn}");
        assert!(
            legacy_marker.exists() && std::fs::metadata(&legacy_marker).unwrap().len() == 0,
            "出所を確認できない空マーカーを自動削除・書き換えしてはいけません"
        );
    }
    #[cfg(not(windows))]
    {
        let err = create_timestamped_backup(&pool, &legacy_dir, 1)
            .await
            .unwrap_err();
        assert!(err.contains("旧版"), "{err}");
        assert!(legacy_marker.exists());
    }

    // 6) 既存の空ディレクトリに対して非置換リネームは置換せずエラーになること
    let src_dir = base.join("noreplace_src");
    let dst_empty_dir = base.join("noreplace_dst_empty");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("probe.txt"), b"from-src").unwrap();
    std::fs::create_dir_all(&dst_empty_dir).unwrap();
    assert!(
        crate::db::rename_dir_noreplace(&src_dir, &dst_empty_dir).is_err(),
        "既存の空ディレクトリを非置換リネームで置き換えてはいけません"
    );
    assert!(
        !dst_empty_dir.join("probe.txt").exists(),
        "既存の空ディレクトリの内容が置き換わってはいけません"
    );

    tricky_pool.close().await;
    pool.close().await;
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn ensure_dir_for_app_creates_nested_dirs_and_preserves_existing_dir_permissions() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_dir_perm_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o750)).unwrap();
    }

    let nested = tmp_dir.join("app_owned").join("backups");
    crate::db::ensure_dir_for_app(&nested, "テスト").unwrap();
    assert!(nested.is_dir());

    // 既存ディレクトリに対して再呼び出ししても成功し、権限を上書きしないこと
    crate::db::ensure_dir_for_app(&tmp_dir, "テスト").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let existing_mode = std::fs::metadata(&tmp_dir).unwrap().permissions().mode() & 0o777;
        let created_mode = std::fs::metadata(&nested).unwrap().permissions().mode() & 0o777;
        assert_eq!(existing_mode, 0o750, "既存ディレクトリの権限を変更してはいけません");
        assert_eq!(created_mode, 0o700, "新規作成した専用ディレクトリは 0700 に設定されること");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn db_process_lock_uses_dedicated_dir_rejects_unknown_file_without_modifying_and_keeps_lock_file() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_db_lock_safe_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("game.db");
    let lock_path = crate::db::db_process_lock_path_for_test(&db_path).unwrap();
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    // 1. 衝突した用途不明の既存ファイルは書き換えずに拒否する
    let foreign_bytes = b"important-unrelated-user-data";
    std::fs::write(&lock_path, foreign_bytes).unwrap();
    let err = match crate::db::acquire_db_process_lock(&db_path) {
        Ok(_) => panic!("用途不明の既存ファイルは拒否されるべきです"),
        Err(e) => e,
    };
    assert!(err.contains("用途不明"), "用途不明エラーであること: {err}");
    assert_eq!(
        std::fs::read(&lock_path).unwrap(),
        foreign_bytes,
        "衝突した既存ファイルの内容が変更・切り詰めされてはいけません"
    );

    // 2. ロックパスがディレクトリの場合も拒否する
    std::fs::remove_file(&lock_path).unwrap();
    std::fs::create_dir(&lock_path).unwrap();
    assert!(crate::db::acquire_db_process_lock(&db_path).is_err());
    std::fs::remove_dir(&lock_path).unwrap();

    // 3. 正常取得 -> 二重取得拒否 -> 解放後もファイルは削除されず再取得できる
    let lock1 = crate::db::acquire_db_process_lock(&db_path)
        .expect("初回ロック取得が成功すること")
        .expect("ファイルDBではロックガードが返ること");
    assert!(lock_path.is_file());
    assert!(crate::db::acquire_db_process_lock(&db_path).is_err());
    drop(lock1);
    assert!(lock_path.is_file(), "解放時にロックファイルを削除・再作成しないこと");
    let content_after_first = std::fs::read(&lock_path).unwrap();

    let lock2 = crate::db::acquire_db_process_lock(&db_path)
        .expect("解放後の再取得が成功すること")
        .unwrap();
    drop(lock2);
    assert_eq!(
        std::fs::read(&lock_path).unwrap(),
        content_after_first,
        "再取得時にロックファイルが切り詰め・再書き込みされないこと"
    );

    // 4. 移行期間の旧ロック (`<db>.lock`) が存在する場合、内容を変更せず旧版との重なりを双方向で防ぐこと
    let legacy_path = tmp_dir.join("game.db.lock");
    let legacy_bytes = b"pid=99999\n";
    std::fs::write(&legacy_path, legacy_bytes).unwrap();
    let old_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&legacy_path)
        .unwrap();
    old_file.try_lock().unwrap();
    assert!(
        crate::db::acquire_db_process_lock(&db_path).is_err(),
        "旧版が旧ロックを保持している間は新版の起動を拒否すること"
    );
    drop(old_file);

    let new_lock = crate::db::acquire_db_process_lock(&db_path)
        .expect("旧版停止後は新版が互換排他込みで起動できること")
        .unwrap();
    let old_retry = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&legacy_path)
        .unwrap();
    assert!(
        old_retry.try_lock().is_err(),
        "新版稼働中は旧版が旧ロックへ排他取得できないこと"
    );
    drop(old_retry);
    drop(new_lock);
    assert_eq!(
        std::fs::read(&legacy_path).unwrap(),
        legacy_bytes,
        "旧ロックファイルの内容は変更されないこと"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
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

#[test]
fn db_process_lock_rejects_existing_empty_lock_file_without_modifying_it() {
    let base = std::env::temp_dir().join(format!(
        "seiryokuzu_empty_lock_reject_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&base).unwrap();
    let db_path = base.join("main.db");
    std::fs::write(&db_path, b"").unwrap();

    let lock_path = db_process_lock_path_for_test(&db_path).unwrap();
    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    // 識別子のない空（0バイト）の既存ファイルを配置する
    std::fs::write(&lock_path, b"").unwrap();

    let err = acquire_db_process_lock(&db_path)
        .err()
        .expect("識別子のない既存の空ロックファイルは拒否されるべきです");
    assert!(
        err.contains("識別子のない用途不明の既存ファイル"),
        "想定外エラー: {err}"
    );
    assert!(
        std::fs::read(&lock_path).unwrap().is_empty(),
        "既存の空ロックファイルを1バイトも書き換えてはいけません"
    );

    // 既存ファイルを除去すれば、原子的公開で正規ロックファイルが作成・取得できること
    std::fs::remove_file(&lock_path).unwrap();
    let guard = acquire_db_process_lock(&db_path).unwrap();
    assert!(guard.is_some());
    drop(guard);
    assert_eq!(
        std::fs::read(&lock_path).unwrap(),
        b"seiryokuzu-db-lock-v1\n",
        "新規作成されたロックファイルには識別子が書き込まれているべきです"
    );

    let _ = std::fs::remove_dir_all(&base);
}

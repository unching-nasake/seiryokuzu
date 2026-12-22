use super::*;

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

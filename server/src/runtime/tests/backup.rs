use super::super::startup::*;
use super::temp_bootstrap_config;
use crate::db;
use chrono::Utc;

#[tokio::test]
async fn resolve_initial_last_auto_backup_unix_persists_and_restores_across_restarts() {
    let pool = db::init_memory_db().await.unwrap();
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_backup_ts_test_{}_{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    let now_unix = 1_800_000_000i64;
    let db_a = temp_dir.join("main_a.db");

    // 1. 初回（DB未設定・バックアップ無し）では now_unix を返し DB へ永続化する
    let init_ts = resolve_initial_last_auto_backup_unix(&pool, &temp_dir, &db_a, None, now_unix).await;
    assert_eq!(init_ts, now_unix);
    assert_eq!(
        db::load_setting(&pool, "last_auto_backup_unix")
            .await
            .as_deref(),
        Some("1800000000")
    );

    // 2. DB に 25 時間前の時刻が保存されていれば再起動時にその時刻を復元する
    let old_ts = now_unix - 25 * 3600;
    db::save_setting(&pool, "last_auto_backup_unix", &old_ts.to_string())
        .await
        .unwrap();
    let restored_ts = resolve_initial_last_auto_backup_unix(&pool, &temp_dir, &db_a, None, now_unix).await;
    assert_eq!(restored_ts, old_ts);

    // 3. 異常な未来値（+2時間）が記録されていた場合は now_unix にクランプする
    let future_ts = now_unix + 7200;
    db::save_setting(&pool, "last_auto_backup_unix", &future_ts.to_string())
        .await
        .unwrap();
    let clamped_ts = resolve_initial_last_auto_backup_unix(&pool, &temp_dir, &db_a, None, now_unix).await;
    assert_eq!(clamped_ts, now_unix);

    // 4. 他DBや帰属不明の旧世代バックアップの時刻は自動保存の基準に使わず、当該DB専用のバックアップのみ使う
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&pool)
        .await
        .unwrap();
    let own_owner = db::ensure_backup_owner_id(&pool).await.unwrap();
    let own_tag = db::backup_namespace_tag(&own_owner, &db_a);
    let other_owner = if own_owner == "aaaaaaaaaaaa" {
        "bbbbbbbbbbbb"
    } else {
        "aaaaaaaaaaaa"
    };
    let other_tag = db::backup_namespace_tag(other_owner, &db_a);
    let clone_tag = db::backup_namespace_tag(&own_owner, &temp_dir.join("prod_source.db"));
    let other_backup = temp_dir.join(format!("seiryokuzu_backup_{other_tag}_20261129_120000_000.db"));
    let clone_source_backup = temp_dir.join(format!("seiryokuzu_backup_{clone_tag}_20261129_120001_000.db"));
    let legacy_backup = temp_dir.join("seiryokuzu_backup_20261129_120000_000.db");
    std::fs::write(&other_backup, b"other").unwrap();
    std::fs::write(&clone_source_backup, b"clone-source").unwrap();
    std::fs::write(&legacy_backup, b"legacy").unwrap();
    let other_ts = std::fs::metadata(&other_backup)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let test_now = other_ts + 3600;
    let ignored_ts = resolve_initial_last_auto_backup_unix(&pool, &temp_dir, &db_a, None, test_now).await;
    assert_eq!(ignored_ts, test_now, "他DB・帰属不明バックアップの時刻を基準にしてはいけません");

    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&pool)
        .await
        .unwrap();
    let own_backup_name = format!("seiryokuzu_backup_{own_tag}_20261129_120000_000.db");
    let own_backup = temp_dir.join(&own_backup_name);
    std::fs::write(&own_backup, b"own").unwrap();
    std::fs::write(
        db::backup_protected_state_path(&temp_dir, &own_tag),
        format!("committed:{own_backup_name}\n"),
    )
    .unwrap();
    let meta_ts = std::fs::metadata(&own_backup)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let test_now2 = meta_ts + 3600;
    let from_file_ts = resolve_initial_last_auto_backup_unix(&pool, &temp_dir, &db_a, None, test_now2).await;
    assert_eq!(from_file_ts, meta_ts);

    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn backup_keep_above_max_preserves_existing_more_than_seven_generations() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("backup_keep_above_max");
    cfg.backup_keep_count =
        crate::config::parse_env_usize_in_range(Some("150"), "SEIRYOKUZU_BACKUP_KEEP", 1, 100, 7);
    assert_eq!(cfg.backup_keep_count, 100);

    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let existing_names: Vec<String> = (1..=8)
        .map(|i| format!("seiryokuzu_backup_20260101_00000{i}_000.db"))
        .collect();
    for name in &existing_names {
        std::fs::write(cfg.backup_dir.join(name), b"existing-backup").unwrap();
    }

    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let created = {
        let _guard = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap().backup
    };

    let backups = db::list_backups(&cfg.backup_dir).unwrap();
    let names: Vec<&str> = backups.iter().map(|b| b.filename.as_str()).collect();
    assert_eq!(
        backups.len(),
        9,
        "上限超過設定でも既定値7へ縮小して既存8世代を削除せず、新規作成分を含む9世代すべて保持されること"
    );
    assert!(names.contains(&created.filename.as_str()));
    for name in &existing_names {
        assert!(
            names.contains(&name.as_str()),
            "既存バックアップ {name} が保持されていること"
        );
    }

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn resolve_initial_last_auto_backup_unix_falls_back_on_type_error_without_panicking() {
    let pool = db::init_memory_db().await.unwrap();
    let now = db::now_rfc3339();
    // last_auto_backup_unix に非UTF-8 BLOB が入っていてもパニックせず既存バックアップ時刻へフォールバックする
    sqlx::query("INSERT INTO game_settings (key, value, updated_at) VALUES ('last_auto_backup_unix', X'FFFE', ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("seiryokuzu_autobackup_fallback_{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("main.db");
    let owner_id = db::ensure_backup_owner_id(&pool).await.unwrap();
    let tag = db::backup_namespace_tag(&owner_id, &db_path);
    let backup_name = format!("seiryokuzu_backup_{tag}_20260101_000000_000.db");
    let backup_file = dir.join(&backup_name);
    std::fs::write(&backup_file, b"ok").unwrap();
    std::fs::write(
        db::backup_protected_state_path(&dir, &tag),
        format!("committed:{backup_name}\n"),
    )
    .unwrap();
    let expected_ts = std::fs::metadata(&backup_file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let now_unix = expected_ts + 3600;

    let resolved = resolve_initial_last_auto_backup_unix(&pool, &dir, &db_path, None, now_unix).await;
    assert_eq!(resolved, expected_ts);

    let _ = std::fs::remove_dir_all(&dir);
}
#[tokio::test]
async fn backup_rotation_retry_preserves_latest_copy_over_future_dated_old_generation() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("backup_retry_protect");
    cfg.backup_keep_count = 1;
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let owner_id = db::ensure_backup_owner_id(&ctx.state.pool).await.unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &cfg.db_path);
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();

    // 未来日付の旧世代を配置する
    let future_old_name = format!("seiryokuzu_backup_{ns_tag}_29990101_000000_000.db");
    let future_old_path = cfg.backup_dir.join(&future_old_name);
    std::fs::write(&future_old_path, b"future-old").unwrap();

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // 未来日付の旧世代を排他ロックして初回整理を失敗させる
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&future_old_path)
            .unwrap();
        let first = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.create_db_backup().await.unwrap()
        };
        assert!(first.rotation_warning.is_none());
        assert!(ctx.state.retry_db_backup_rotation().await.is_err());
        assert!(cfg.backup_dir.join(&first.backup.filename).exists());
        assert!(future_old_path.exists());

        // 途中で別の作成が成功した場合は、古い保護対象 (first) ではなく新しい作成 (second) を保護対象にする
        let second = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.create_db_backup().await.unwrap()
        };
        assert!(second.rotation_warning.is_none());
        assert!(ctx.state.retry_db_backup_rotation().await.is_err());
        assert_ne!(first.backup.filename, second.backup.filename);
        drop(_lock);

        // 整理だけ再試行すると、未来日付旧世代と古い first が削除され、最新の second のみが残ること
        let deleted = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.retry_db_backup_rotation().await.unwrap()
        };
        assert!(deleted >= 1);
        let remaining =
            db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            remaining[0].filename, second.backup.filename,
            "整理再試行で新しいコピーが消されず、最新の作成ファイルが保護されるべきです"
        );
        assert!(!future_old_path.exists());
    }

    #[cfg(not(windows))]
    {
        let first = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.create_db_backup().await.unwrap()
        };
        // 整理再試行前に未来日付の旧世代が残存している状態を模擬して保護対象引継ぎを検証
        std::fs::write(&future_old_path, b"future-old").unwrap();
        let deleted = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.retry_db_backup_rotation().await.unwrap()
        };
        assert_eq!(deleted, 1);
        let remaining =
            db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].filename, first.backup.filename);
    }

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn backup_rotation_retry_after_restart_restores_protected_copy_and_rejects_when_unknown() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("backup_retry_restart");
    cfg.backup_keep_count = 1;
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let owner_id = db::ensure_backup_owner_id(&ctx.state.pool).await.unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &cfg.db_path);
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();

    // 未来日付の旧世代を配置する
    let future_old_name = format!("seiryokuzu_backup_{ns_tag}_29990101_000000_000.db");
    let future_old_path = cfg.backup_dir.join(&future_old_name);
    std::fs::write(&future_old_path, b"future-old").unwrap();

    #[cfg(windows)]
    let created_name = {
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&future_old_path)
            .unwrap();
        let res = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.create_db_backup().await.unwrap()
        };
        assert!(res.rotation_warning.is_none());
        assert!(ctx.state.retry_db_backup_rotation().await.is_err());
        drop(_lock);
        res.backup.filename
    };
    #[cfg(not(windows))]
    let created_name = {
        let res = {
            let _g = ctx.state.db_backup_lock.lock().await;
            ctx.state.create_db_backup().await.unwrap()
        };
        std::fs::write(&future_old_path, b"future-old").unwrap();
        res.backup.filename
    };

    // サーバーを再起動（新しい AppState を構築しメモリ上の latest_backup_filename を失わせる）
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx2 = bootstrap_server(cfg.clone()).await.unwrap();
    assert!(ctx2.state.latest_backup_filename.lock().is_none());

    // 再起動後に整理のみ再試行しても、DB から保護対象を復元して直前のコピーを残し未来日付の旧世代を削除する
    let deleted = {
        let _g = ctx2.state.db_backup_lock.lock().await;
        ctx2.state.retry_db_backup_rotation().await.unwrap()
    };
    assert_eq!(deleted, 1);
    let remaining =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        remaining[0].filename, created_name,
        "再起動をまたぐ整理再試行後も直前に作成したコピーが残るべきです"
    );
    assert!(!future_old_path.exists());

    // 保護対象が不明な状態（保存先の保護記録欠損）では整理のみの再試行を拒否し、ファイルを削除しないこと
    *ctx2.state.latest_backup_filename.lock() = None;
    let state_file = db::backup_protected_state_path(&cfg.backup_dir, &ns_tag);
    std::fs::remove_file(&state_file).unwrap();
    std::fs::write(&future_old_path, b"future-old").unwrap();
    let err = {
        let _g = ctx2.state.db_backup_lock.lock().await;
        ctx2.state.retry_db_backup_rotation().await.unwrap_err()
    };
    assert!(err.contains("保護すべき最新バックアップが特定できない"), "{err}");
    assert!(cfg.backup_dir.join(&created_name).exists());
    assert!(future_old_path.exists());

    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn backup_rotation_does_not_delete_newer_copy_after_commit_failure_or_same_place_restore() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("backup_protect_commit_and_restore");
    cfg.backup_keep_count = 1;
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let owner_id = db::ensure_backup_owner_id(&ctx.state.pool).await.unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &cfg.db_path);
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();

    // 1) まず旧世代バックアップを1件作成（keep_count=1 で正常確定）
    let first = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap()
    };
    assert!(first.rotation_warning.is_none());

    // 未来日付の旧世代も配置し、ファイル名ソートだけでは旧ファイルが勝つ条件を作る
    let future_old_name = format!("seiryokuzu_backup_{ns_tag}_29990101_000000_000.db");
    let future_old_path = cfg.backup_dir.join(&future_old_name);
    std::fs::write(&future_old_path, b"future-old").unwrap();

    // 2) 新しいコピー作成時の「保護情報の確定書き込み」を失敗させる
    // コピー自体は成功し警告が返るが、保護記録は pending（未確定）のままとなり、整理は中止されること
    db::inject_next_protected_commit_failure(&cfg.backup_dir, &ns_tag);
    let second = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap()
    };
    let warning = second
        .rotation_warning
        .as_deref()
        .expect("保護情報の確定失敗時は呼び出し元へ警告が返るべきです");
    assert!(warning.contains("保護情報の確定に失敗"), "{warning}");
    let newer_path = cfg.backup_dir.join(&second.backup.filename);
    assert!(newer_path.exists(), "コピー自体は作成されていること");
    assert!(future_old_path.exists(), "確定失敗時は整理が中止されること");

    // 再起動後に整理再試行しても、未確定状態のため古い保護名だけで新しい方を削除せず中止すること
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx2 = bootstrap_server(cfg.clone()).await.unwrap();
    let retry_err = {
        let _g = ctx2.state.db_backup_lock.lock().await;
        ctx2.state.retry_db_backup_rotation().await.unwrap_err()
    };
    assert!(retry_err.contains("未確定"), "{retry_err}");
    assert!(newer_path.exists(), "未確定状態の再試行で新しいコピーが消されてはいけません");
    assert!(future_old_path.exists());

    // 3) 次に正常な新バックアップを作成し、その直後に「新バックアップから同じ場所へ DB 復元＋再起動」を行う
    // DB 内はバックアップ時点へ巻き戻るが、保存先の保護記録により新しいコピーが優先保護され旧ファイルのみ消えること
    #[cfg(windows)]
    let third_name = {
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&future_old_path)
            .unwrap();
        let third = {
            let _g = ctx2.state.db_backup_lock.lock().await;
            ctx2.state.create_db_backup().await.unwrap()
        };
        assert!(third.rotation_warning.is_none());
        assert!(ctx2.state.retry_db_backup_rotation().await.is_err());
        drop(_lock);
        third.backup.filename
    };
    #[cfg(not(windows))]
    let third_name = {
        let third = {
            let _g = ctx2.state.db_backup_lock.lock().await;
            ctx2.state.create_db_backup().await.unwrap()
        };
        std::fs::write(&future_old_path, b"future-old").unwrap();
        third.backup.filename
    };
    let third_path = cfg.backup_dir.join(&third_name);
    assert!(third_path.exists());
    assert!(future_old_path.exists());

    // 同じ場所 (cfg.db_path) へ third_path を復元して再起動する
    ctx2.state.pool.close().await;
    drop(ctx2);
    for _ in 0..20 {
        let _ = std::fs::remove_file(&cfg.db_path);
        let _ = std::fs::remove_file(cfg.db_path.with_extension("db-wal"));
        let _ = std::fs::remove_file(cfg.db_path.with_extension("db-shm"));
        if !cfg.db_path.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    std::fs::copy(&third_path, &cfg.db_path).unwrap();

    let ctx3 = bootstrap_server(cfg.clone()).await.unwrap();
    let deleted = {
        let _g = ctx3.state.db_backup_lock.lock().await;
        ctx3.state.retry_db_backup_rotation().await.unwrap()
    };
    assert!(deleted >= 1);
    assert!(
        third_path.exists(),
        "同じ場所への復元・再起動後も新しいコピーは削除されてはいけません"
    );
    assert!(
        !future_old_path.exists(),
        "未来日付の旧ファイルが整理されていること"
    );

    ctx3.state.pool.close().await;
    drop(ctx3);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn resolve_initial_last_auto_backup_unix_excludes_unconfirmed_publish_sync_failure_copy() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_unconfirmed_ts_{}",
        rand::random::<u64>()
    ));
    let backup_dir = temp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = temp_dir.join("main.db");
    let pool = db::init_db(&db_path).await.unwrap();
    let now_unix = Utc::now().timestamp();

    // 1) 初回バックアップの本体公開後同期（0回目=pending同期, 1回目=本体公開後同期）に失敗し、
    // 最終ファイル名が見えたまま pending: が残る状況を再現
    db::inject_dir_sync_failure_on_nth_call(&backup_dir, 1);
    let err = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap_err();
    assert!(err.contains("親ディレクトリ同期失敗"), "{err}");
    let owner_id = db::load_backup_owner_id(&pool).await.unwrap().unwrap();
    let visible = db::list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
    assert_eq!(visible.len(), 1, "公開リネーム後の同期失敗で最終ファイル名が見えている前提です");

    // 再起動相当で成功時刻を再評価しても、未確定コピーの時刻は採用されず 0（即時再作成対象）になること
    let ts_after_first_fail =
        resolve_initial_last_auto_backup_unix(&pool, &backup_dir, &db_path, None, now_unix).await;
    assert_eq!(
        ts_after_first_fail, 0,
        "公開同期失敗コピーを成功時刻として先送りしてはいけません"
    );

    // 1-b) 2回目も連続で本体公開後同期に失敗（0回目=pending同期, 1回目=本体公開後同期）し、
    // ディスク上に1回目・2回目の2ファイルが残った状態で再起動しても、先に失敗した1回目が成功扱いにならないこと
    db::inject_dir_sync_failure_on_nth_call(&backup_dir, 1);
    let err2 = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap_err();
    assert!(err2.contains("親ディレクトリ同期失敗"), "{err2}");
    let visible2 = db::list_backups_for_owner(&backup_dir, &db_path, &owner_id, None).unwrap();
    assert_eq!(visible2.len(), 2, "2回連続の公開同期失敗で2ファイルが残っている前提です");
    let ts_after_second_fail =
        resolve_initial_last_auto_backup_unix(&pool, &backup_dir, &db_path, None, now_unix).await;
    assert_eq!(
        ts_after_second_fail, 0,
        "2回連続の公開同期失敗後に1回目の失敗コピーを成功時刻扱いしてはいけません"
    );

    // 2) 裏づけのない DB 時刻（過去の時刻や旧版が未確定コピーに対して保存した現在時刻）があっても、
    //    外部に確定済み履歴がない pending 状態では DB 時刻を採用せず 0（即時再作成対象）になること
    let old_success_unix = now_unix - 24 * 3600;
    db::save_setting(&pool, "last_auto_backup_unix", &old_success_unix.to_string())
        .await
        .unwrap();
    let ts_with_old_db =
        resolve_initial_last_auto_backup_unix(&pool, &backup_dir, &db_path, None, now_unix).await;
    assert_eq!(
        ts_with_old_db, 0,
        "外部に確定済み履歴がない pending 状態では裏づけのない DB 時刻で再作成を遅らせてはいけません"
    );

    // 3) 正常にバックアップを確定した後は、その確定済みコピーの時刻が成功時刻として採用されること
    let ok = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap();
    assert!(ok.rotation_warning.is_none());
    let ts_after_commit = resolve_initial_last_auto_backup_unix(
        &pool,
        &backup_dir,
        &db_path,
        None,
        now_unix + 10,
    )
    .await;
    assert!(
        ts_after_commit >= ok.backup.modified_unix.min(now_unix + 10)
            && ts_after_commit > old_success_unix,
        "確定済みバックアップの時刻が採用されるべきです: {ts_after_commit}"
    );

    pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn resolve_initial_last_auto_backup_state_handles_lock_timeout_and_shutdown_without_persisting_now() {
    // パスに「シャットダウン」を含めても通常のタイムアウトが停止扱いにならないことを同時に検証する
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_シャットダウン_initial_backup_state_{}",
        rand::random::<u64>()
    ));
    let backup_dir = temp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = temp_dir.join("main.db");
    let pool = db::init_db(&db_path).await.unwrap();
    let now_unix = Utc::now().timestamp();

    // 確定済みバックアップを1件作成した後、DB 側の last_auto_backup_unix を空にする
    let created = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap()
        .backup;
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&pool)
        .await
        .unwrap();
    let owner_id = db::load_backup_owner_id(&pool).await.unwrap().unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &db_path);
    let ns_lock_path = backup_dir.join(format!(".seiryokuzu_backup_lock_{ns_tag}.lock"));
    let deploy_lock_path = temp_dir.join(".seiryokuzu_deploy_id.lock");

    // 1) 名前空間ロック競合によるタイムアウト時は、パスに「シャットダウン」を含んでいても
    //    Shutdown ではなく DeferredReconcile を返し、DB に現在時刻を保存しないこと
    let ns_lock = db::acquire_namespace_backup_lock(&backup_dir, &ns_tag).unwrap();
    let state_timeout = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_millis(80),
        None,
        now_unix,
    )
    .await;
    assert_eq!(state_timeout, InitialAutoBackupState::DeferredReconcile);
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none(),
        "確認不能時に現在時刻を初回基準として保存してはいけません"
    );

    // 2) 名前空間ロックの WouldBlock を実際に観測してから停止通知を送り、Shutdown を返して DB に保存しないこと
    let ns_watch = db::LockContentionWatchGuard::register(&ns_lock_path);
    let (stx, srx) = tokio::sync::watch::channel(false);
    let pool_clone = pool.clone();
    let dir_clone = backup_dir.clone();
    let db_clone = db_path.clone();
    let task_ns = tokio::spawn(async move {
        resolve_initial_last_auto_backup_state(
            &pool_clone,
            &dir_clone,
            &db_clone,
            None,
            std::time::Duration::from_secs(30),
            Some(&srx),
            now_unix,
        )
        .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        ns_watch.wait_until_waiters(1),
    )
    .await
    .expect("名前空間ロックの競合 (WouldBlock) を観測するはずです");
    assert!(
        !task_ns.is_finished(),
        "停止通知前に名前空間ロック待ちの初期照合が終了してはいけません"
    );
    stx.send(true).unwrap();
    let state_shutdown_ns = tokio::time::timeout(std::time::Duration::from_secs(2), task_ns)
        .await
        .expect("名前空間ロック待ちの初期照合が停止通知で終了するはずです")
        .unwrap();
    assert_eq!(state_shutdown_ns, InitialAutoBackupState::Shutdown);
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none()
    );
    drop(ns_watch);
    drop(ns_lock);

    // 3) デプロイIDロックにも初回照合の期限が伝播し、パスに「シャットダウン」を含んでいても
    //    期限内に DeferredReconcile で戻って DB に現在時刻を保存しないこと
    let deploy_lock_file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&deploy_lock_path)
        .unwrap();
    deploy_lock_file.lock().unwrap();
    let deploy_timeout_state = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        resolve_initial_last_auto_backup_state(
            &pool,
            &backup_dir,
            &db_path,
            None,
            std::time::Duration::from_millis(80),
            None,
            now_unix,
        ),
    )
    .await
    .expect("デプロイIDロックにも初回照合の期限 (80ms) が適用されるはずです");
    assert_eq!(
        deploy_timeout_state,
        InitialAutoBackupState::DeferredReconcile
    );
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none()
    );

    // 4) デプロイIDロックの WouldBlock を実際に観測してから停止通知を送り、Shutdown を返して DB に保存しないこと
    let deploy_watch = db::LockContentionWatchGuard::register(&deploy_lock_path);
    let (stx2, srx2) = tokio::sync::watch::channel(false);
    let pool_clone2 = pool.clone();
    let dir_clone2 = backup_dir.clone();
    let db_clone2 = db_path.clone();
    let task_dep = tokio::spawn(async move {
        resolve_initial_last_auto_backup_state(
            &pool_clone2,
            &dir_clone2,
            &db_clone2,
            None,
            std::time::Duration::from_secs(30),
            Some(&srx2),
            now_unix,
        )
        .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        deploy_watch.wait_until_waiters(1),
    )
    .await
    .expect("デプロイIDロックの競合 (WouldBlock) を観測するはずです");
    assert!(
        !task_dep.is_finished(),
        "停止通知前にデプロイIDロック待ちの初期照合が終了してはいけません"
    );
    stx2.send(true).unwrap();
    let state_shutdown_dep = tokio::time::timeout(std::time::Duration::from_secs(2), task_dep)
        .await
        .expect("デプロイIDロック待ちの初期照合が停止通知で終了するはずです")
        .unwrap();
    assert_eq!(state_shutdown_dep, InitialAutoBackupState::Shutdown);
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none()
    );
    drop(deploy_watch);
    drop(deploy_lock_file);

    // 5) ロック解放後に再照合すると、確定済みバックアップの時刻が Resolved として復元されること
    let state_ok = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_secs(5),
        None,
        now_unix + 10,
    )
    .await;
    assert_eq!(
        state_ok,
        InitialAutoBackupState::Confirmed {
            last_backup_unix: created.modified_unix.min(now_unix + 10),
            externally_confirmed_unix: Some(created.modified_unix.min(now_unix + 10)),
        }
    );

    pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn resolve_initial_last_auto_backup_state_distinguishes_access_error_from_true_initial() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_access_err_initial_{}",
        rand::random::<u64>()
    ));
    let backup_dir = temp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = temp_dir.join("main.db");
    let pool = db::init_db(&db_path).await.unwrap();
    let now_unix = Utc::now().timestamp();

    // 確定済みバックアップを1件作成した後、DB の last_auto_backup_unix を消す
    let created = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap()
        .backup;
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&pool)
        .await
        .unwrap();

    // 1) デプロイIDファイルのアクセス拒否は「記録なし」ではなく DeferredReconcile になり、現在時刻を保存しないこと
    let deploy_id_path = temp_dir.join(".seiryokuzu_deploy_id");
    {
        let _deny = db::AccessDeniedPathGuard::inject(&deploy_id_path);
        let state = resolve_initial_last_auto_backup_state(
            &pool,
            &backup_dir,
            &db_path,
            None,
            std::time::Duration::from_secs(2),
            None,
            now_unix + 100,
        )
        .await;
        assert_eq!(state, InitialAutoBackupState::DeferredReconcile);
        assert!(
            db::load_setting_strict(&pool, "last_auto_backup_unix")
                .await
                .unwrap()
                .is_none(),
            "デプロイIDアクセスエラー時に現在時刻を初回保存してはいけません"
        );
    }

    // 2) 保存先ディレクトリのアクセス拒否も DeferredReconcile になり、現在時刻を保存しないこと
    {
        let _deny = db::AccessDeniedPathGuard::inject(&backup_dir);
        let state = resolve_initial_last_auto_backup_state(
            &pool,
            &backup_dir,
            &db_path,
            None,
            std::time::Duration::from_secs(2),
            None,
            now_unix + 100,
        )
        .await;
        assert_eq!(state, InitialAutoBackupState::DeferredReconcile);
        assert!(
            db::load_setting_strict(&pool, "last_auto_backup_unix")
                .await
                .unwrap()
                .is_none(),
            "保存先アクセスエラー時に現在時刻を初回保存してはいけません"
        );
    }

    // 3) アクセス復旧後は、既存の確定済みバックアップ時刻を採用すること
    let recovered = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        now_unix + 100,
    )
    .await;
    assert_eq!(
        recovered,
        InitialAutoBackupState::Confirmed {
            last_backup_unix: created.modified_unix.min(now_unix + 100),
            externally_confirmed_unix: Some(created.modified_unix.min(now_unix + 100)),
        }
    );

    pool.close().await;

    // 4) 真の初回（デプロイIDも保存先も存在しない）は従来どおり現在時刻で初期化すること
    let fresh_dir = temp_dir.join("fresh");
    let fresh_backup_dir = fresh_dir.join("backups_not_yet");
    let fresh_db_path = fresh_dir.join("fresh.db");
    let fresh_pool = db::init_db(&fresh_db_path).await.unwrap();
    let fresh_now = now_unix + 200;
    let initial = resolve_initial_last_auto_backup_state(
        &fresh_pool,
        &fresh_backup_dir,
        &fresh_db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        fresh_now,
    )
    .await;
    assert_eq!(
        initial,
        InitialAutoBackupState::Confirmed {
            last_backup_unix: fresh_now,
            externally_confirmed_unix: None,
        }
    );
    assert_eq!(
        db::load_setting_strict(&fresh_pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .as_deref(),
        Some(fresh_now.to_string().as_str())
    );

    fresh_pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn periodic_backup_holds_unconfirmable_dir_excludes_unconfirmed_timestamp_and_recovers_on_preexisting_sibling()
{
    let (temp_dir, mut cfg) = temp_bootstrap_config("periodic_backup_durability_hold");
    cfg.backup_keep_count = 2;
    let shared_parent = temp_dir.join("shared");
    let preexisting_sibling = shared_parent.join("preexisting_sibling");
    std::fs::create_dir_all(&preexisting_sibling).unwrap();

    // 1) 未作成の保存先 (shared/uncreated_child) に対する定期バックアップ試行
    let uncreated_child = shared_parent.join("uncreated_child");
    cfg.backup_dir = uncreated_child.clone();
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&ctx.state.pool)
        .await
        .unwrap();

    #[cfg(windows)]
    {
        let step = super::super::tasks::run_periodic_backup_attempt(&ctx.state).await;
        assert_eq!(
            step,
            super::super::tasks::PeriodicBackupStepOutcome::HeldBeforeCopy,
            "Windows で未作成の保存先へ定期バックアップが未確定コピーを作ってはいけません"
        );
        assert!(
            !uncreated_child.exists(),
            "保留時は未作成の保存先ディレクトリや未確定コピーを作成しないこと"
        );
        assert!(
            db::load_setting_strict(&ctx.state.pool, "last_auto_backup_unix")
                .await
                .unwrap()
                .is_none(),
            "保留時に last_auto_backup_unix を保存してはいけません"
        );

        // 2) 手動バックアップ等で未同期ディレクトリと未確定コピーが1件できた後も、
        //    定期バックアップは追加の未確定コピーを作らず保留し、初期照合も未確定コピーを成功時刻に含めないこと
        let manual = db::create_timestamped_backup(&ctx.state.pool, &uncreated_child, 2)
            .await
            .unwrap();
        assert_eq!(
            manual.partial_reason,
            Some(db::BackupPartialReason::ProtectionCommitFailed)
        );
        let owner_id = db::load_backup_owner_id(&ctx.state.pool).await.unwrap().unwrap();
        let before_count = db::list_backups_for_owner(
            &uncreated_child,
            &cfg.db_path,
            &owner_id,
            None,
        )
        .unwrap()
        .len();
        assert_eq!(before_count, 1);

        let step2 = super::super::tasks::run_periodic_backup_attempt(&ctx.state).await;
        assert_eq!(
            step2,
            super::super::tasks::PeriodicBackupStepOutcome::HeldBeforeCopy,
            "未同期マーカーが残る保存先に定期バックアップが未確定コピーを作り続けてはいけません"
        );
        let after_count = db::list_backups_for_owner(
            &uncreated_child,
            &cfg.db_path,
            &owner_id,
            None,
        )
        .unwrap()
        .len();
        assert_eq!(after_count, 1, "未確定コピーが増えてはいけません");
        assert!(
            db::load_setting_strict(&ctx.state.pool, "last_auto_backup_unix")
                .await
                .unwrap()
                .is_none()
        );

        let state_unconfirmed = resolve_initial_last_auto_backup_state(
            &ctx.state.pool,
            &uncreated_child,
            &cfg.db_path,
            None,
            std::time::Duration::from_secs(2),
            None,
            Utc::now().timestamp(),
        )
        .await;
        assert_eq!(
            state_unconfirmed,
            InitialAutoBackupState::DeferredReconcile,
            "未同期保存先の未確定コピーを確定成功時刻に含めず短期再照合へ回すべきです"
        );
    }

    ctx.state.pool.close().await;
    drop(ctx);

    // 3) 同じ親にある既設の兄弟保存先へ切り替えた後は、未確認の子と混同せず定期バックアップが成功・確定すること
    let mut cfg_sibling = cfg.clone();
    cfg_sibling.backup_dir = preexisting_sibling.clone();
    let ctx_sibling = bootstrap_server(cfg_sibling.clone()).await.unwrap();
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&ctx_sibling.state.pool)
        .await
        .unwrap();

    // 保護確定失敗が起きた場合も、未確定コピーを last_auto_backup_unix に含めないこと
    let owner_id_sib = db::ensure_backup_owner_id(&ctx_sibling.state.pool).await.unwrap();
    let ns_tag_sib = db::backup_namespace_tag(&owner_id_sib, &cfg_sibling.db_path);
    db::inject_next_protected_commit_failure(&preexisting_sibling, &ns_tag_sib);
    let step_commit_fail = super::super::tasks::run_periodic_backup_attempt(&ctx_sibling.state).await;
    assert_eq!(
        step_commit_fail,
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded
    );
    assert!(
        db::load_setting_strict(&ctx_sibling.state.pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none(),
        "保護情報確定失敗の未確定コピーを確定成功時刻として保存してはいけません"
    );

    // 正常実行時は確定し、last_auto_backup_unix が更新されること
    let step_ok = super::super::tasks::run_periodic_backup_attempt(&ctx_sibling.state).await;
    match step_ok {
        super::super::tasks::PeriodicBackupStepOutcome::Confirmed {
            updated_unix,
            retry_rotation: false,
        } => {
            assert_eq!(
                db::load_setting_strict(&ctx_sibling.state.pool, "last_auto_backup_unix")
                    .await
                    .unwrap()
                    .as_deref(),
                Some(updated_unix.to_string().as_str())
            );
        }
        other => panic!("既設の兄弟保存先では定期バックアップが確定成功するはずです: {other:?}"),
    }

    ctx_sibling.state.pool.close().await;
    drop(ctx_sibling);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn initial_backup_reconcile_handles_legacy_db_ts_missing_state_and_unreadable_mtime() {
    let temp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_reconcile_edge_cases_{}",
        rand::random::<u64>()
    ));
    let backup_dir = temp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let db_path = temp_dir.join("main.db");
    let pool = db::init_db(&db_path).await.unwrap();
    let now_unix = Utc::now().timestamp();

    // 1) 確定済みバックアップを1件作成し、その時刻を基準にする
    let first = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap()
        .backup;
    let owner_id = db::load_backup_owner_id(&pool).await.unwrap().unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &db_path);
    let state_path = db::backup_protected_state_path(&backup_dir, &ns_tag);

    // 2) 課題3: 2件目で保護確定に失敗して pending (last_confirmed = first) になり、
    //    さらに旧版が未確定コピーに対して保存した新しい DB 時刻 (now_unix + 3600) が残った状態で再起動しても、
    //    外部の確定済み履歴 (first) を優先し、裏づけのない DB 時刻を採用しないこと
    db::inject_next_protected_commit_failure(&backup_dir, &ns_tag);
    let second = db::create_timestamped_backup(&pool, &backup_dir, 3)
        .await
        .unwrap();
    assert_eq!(
        second.partial_reason,
        Some(db::BackupPartialReason::ProtectionCommitFailed)
    );
    let stale_newer_db_ts = now_unix + 3600;
    db::save_setting(
        &pool,
        "last_auto_backup_unix",
        &stale_newer_db_ts.to_string(),
    )
    .await
    .unwrap();
    let state_pending = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        stale_newer_db_ts,
    )
    .await;
    assert_eq!(
        state_pending,
        InitialAutoBackupState::UnconfirmedPending {
            last_confirmed_unix: first.modified_unix.min(stale_newer_db_ts),
            unconfirmed_count: 1,
        },
        "pending 時は旧版の新しい DB 時刻ではなく確認済みの外部履歴を優先するべきです"
    );

    // 3) 課題4: 保護記録ファイルが失われても、現行形式 (v2) のコピーを更新時刻だけで確定扱いしないこと
    std::fs::remove_file(&state_path).unwrap();
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_auto_backup_unix'")
        .execute(&pool)
        .await
        .unwrap();
    let res_missing_state = db::resolve_confirmed_backup_timestamp_for_owner_with_shutdown(
        &backup_dir,
        &db_path,
        &owner_id,
        None,
        std::time::Duration::from_secs(2),
        None,
    );
    assert_eq!(
        res_missing_state,
        db::BackupTimestampResolution::UnconfirmedPending {
            last_confirmed_unix: None,
            unconfirmed_count: 2,
        },
        "保護記録欠損時に現行形式コピーを更新時刻だけで確定扱いしてはいけません"
    );
    let state_missing = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        now_unix + 100,
    )
    .await;
    assert_eq!(
        state_missing,
        InitialAutoBackupState::UnconfirmedPending {
            last_confirmed_unix: 0,
            unconfirmed_count: 2,
        }
    );
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none()
    );

    // 4) 課題5: 確定済みコピーは存在するが confirmed_unix がなくファイルの更新時刻も 0（取得不能相当）の場合、
    //    初回扱いで現在時刻を DB に保存せず DeferredReconcile (Unavailable) とすること
    std::fs::write(&state_path, format!("committed:{}\n", first.filename)).unwrap();
    let first_file = std::fs::OpenOptions::new()
        .write(true)
        .open(backup_dir.join(&first.filename))
        .unwrap();
    first_file
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    drop(first_file);

    let res_zero_mtime = db::resolve_confirmed_backup_timestamp_for_owner_with_shutdown(
        &backup_dir,
        &db_path,
        &owner_id,
        None,
        std::time::Duration::from_secs(2),
        None,
    );
    assert!(
        matches!(
            res_zero_mtime,
            db::BackupTimestampResolution::Unavailable {
                interrupted: false,
                ..
            }
        ),
        "有効な更新時刻を取得できない既存コピーは Unavailable になるべきです: {res_zero_mtime:?}"
    );
    let state_zero_mtime = resolve_initial_last_auto_backup_state(
        &pool,
        &backup_dir,
        &db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        now_unix + 200,
    )
    .await;
    assert_eq!(state_zero_mtime, InitialAutoBackupState::DeferredReconcile);
    assert!(
        db::load_setting_strict(&pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .is_none(),
        "既存コピーの更新時刻を取得できない場合に初回扱いで現在時刻を保存してはいけません"
    );

    pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn periodic_backup_scheduler_caps_unconfirmed_copies_and_recovers_after_commit() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("periodic_unconfirmed_cap");
    cfg.backup_keep_count = 1;
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let owner_id = db::ensure_backup_owner_id(&ctx.state.pool).await.unwrap();
    let ns_tag = db::backup_namespace_tag(&owner_id, &cfg.db_path);

    // 1) 旧世代となる確定済みバックアップを 1 件作成する
    let first = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap().backup
    };
    let initial_ts = first.modified_unix;
    db::save_setting(
        &ctx.state.pool,
        "last_auto_backup_unix",
        &initial_ts.to_string(),
    )
    .await
    .unwrap();

    let mut scheduler = super::super::tasks::PeriodicBackupScheduler::new(Some(initial_ts), 3600);
    let t0 = tokio::time::Instant::now();
    let due_unix = initial_ts + 7200;

    // 2) 1回目の保護確定失敗: 未確定コピーを成功時刻に進めず、完了時点基準の待機時間が設定されて短期再試行を抑止すること
    db::inject_next_protected_commit_failure(&cfg.backup_dir, &ns_tag);
    assert!(scheduler.should_attempt_backup(due_unix, t0));
    let out1 = scheduler.execute_scheduled_attempt(&ctx.state).await;
    let after_out1 = tokio::time::Instant::now();
    assert_eq!(
        out1,
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded
    );
    assert_eq!(scheduler.last_auto_backup_unix, Some(initial_ts));
    assert_eq!(
        db::load_setting_strict(&ctx.state.pool, "last_auto_backup_unix")
            .await
            .unwrap()
            .as_deref(),
        Some(initial_ts.to_string().as_str())
    );
    assert!(
        !scheduler.should_attempt_backup(
            due_unix + 60,
            after_out1 + std::time::Duration::from_secs(60)
        ),
        "待機時間内の短期ティックでは再作成してはいけません"
    );
    let count_after_1 =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None)
            .unwrap()
            .len();
    assert_eq!(count_after_1, 2);

    // 3) 待機後の2回目も保護確定失敗: 連続上限 (2回) に達して自動フルコピー増加を停止すること
    let t1 = scheduler.next_backup_retry_at.unwrap();
    db::inject_next_protected_commit_failure(&cfg.backup_dir, &ns_tag);
    assert!(scheduler.should_attempt_backup(due_unix + 1000, t1));
    let out2 = scheduler.execute_scheduled_attempt(&ctx.state).await;
    assert_eq!(
        out2,
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded
    );
    assert!(scheduler.is_paused_by_unconfirmed_limit());
    let count_after_2 =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None)
            .unwrap()
            .len();
    assert_eq!(count_after_2, 3);
    assert!(
        cfg.backup_dir.join(&first.filename).exists(),
        "連続失敗中は旧世代を残したまま安全側に止めること"
    );

    // 4) 課題1: 障害が継続したまま再起動しても、永続化された未確定上限・停止状態が復元され追加コピーしないこと
    let restarted_state = resolve_initial_last_auto_backup_state(
        &ctx.state.pool,
        &cfg.backup_dir,
        &cfg.db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        due_unix + 1500,
    )
    .await;
    let mut restarted_scheduler =
        super::super::tasks::PeriodicBackupScheduler::from_initial_state(restarted_state, 3600)
            .expect("再起動後の初期照合でスケジューラが構築できるはずです");
    assert!(
        restarted_scheduler.is_paused_by_unconfirmed_limit(),
        "再起動後も未確定上限・停止状態が復元されるべきです"
    );
    assert_eq!(
        restarted_scheduler.execute_scheduled_attempt(&ctx.state).await,
        super::super::tasks::PeriodicBackupStepOutcome::HeldByUnconfirmedLimit
    );

    // 4-b) 課題3: 外部照合不能時に旧版由来の新しい DB 時刻が残っていても、抑止が誤解除されないこと
    let bogus_newer_db_ts = due_unix + 9999;
    db::save_setting(
        &ctx.state.pool,
        "last_auto_backup_unix",
        &bogus_newer_db_ts.to_string(),
    )
    .await
    .unwrap();
    {
        let _deny = db::AccessDeniedPathGuard::inject(&cfg.backup_dir);
        let unavail_state = resolve_initial_last_auto_backup_state(
            &ctx.state.pool,
            &cfg.backup_dir,
            &cfg.db_path,
            None,
            std::time::Duration::from_secs(2),
            None,
            bogus_newer_db_ts,
        )
        .await;
        assert_eq!(
            unavail_state,
            InitialAutoBackupState::DeferredReconcile,
            "外部照合不能時は旧 DB 時刻で Resolved にせず DeferredReconcile へ回すべきです"
        );
        assert!(restarted_scheduler.apply_reconcile_state(unavail_state));
        assert!(
            restarted_scheduler.is_paused_by_unconfirmed_limit(),
            "外部照合不能時に抑止が誤解除されてはいけません"
        );
        assert!(
            restarted_scheduler.last_auto_backup_unix.is_none(),
            "外部照合不能時は短期再照合を維持するべきです"
        );
    }
    // 裏づけのない DB のみの Confirmed でも抑止が解除されないこと
    assert!(
        restarted_scheduler.apply_reconcile_state(InitialAutoBackupState::Confirmed {
            last_backup_unix: bogus_newer_db_ts,
            externally_confirmed_unix: None,
        })
    );
    assert!(
        restarted_scheduler.is_paused_by_unconfirmed_limit(),
        "外部確認の裏づけがない DB 時刻だけでは抑止を解除してはいけません"
    );

    // 3回目・4回目は再照合のみ行い、追加フルコピーを作成しないこと（容量が増え続けない）
    for step in 0..2 {
        let reconcile = resolve_initial_last_auto_backup_state(
            &ctx.state.pool,
            &cfg.backup_dir,
            &cfg.db_path,
            None,
            std::time::Duration::from_secs(2),
            None,
            due_unix + 2000 + step * 60,
        )
        .await;
        assert!(scheduler.apply_reconcile_state(reconcile));
        assert!(scheduler.is_paused_by_unconfirmed_limit());
        let held = scheduler.execute_scheduled_attempt(&ctx.state).await;
        assert_eq!(
            held,
            super::super::tasks::PeriodicBackupStepOutcome::HeldByUnconfirmedLimit
        );
    }
    let count_while_paused =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None)
            .unwrap()
            .len();
    assert_eq!(
        count_while_paused, 3,
        "連続失敗・再起動中に未確定フルコピーが増え続けてはいけません"
    );

    // 5) 復旧後（原因解消＋確定バックアップ作成）に短期再照合すると抑止が解除され、
    //    次回の定期バックアップが通常運転へ戻ること
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let recovered = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap()
    };
    assert!(recovered.partial_reason.is_none());
    let reconcile_ok = resolve_initial_last_auto_backup_state(
        &ctx.state.pool,
        &cfg.backup_dir,
        &cfg.db_path,
        None,
        std::time::Duration::from_secs(2),
        None,
        recovered.backup.modified_unix + 10,
    )
    .await;
    assert!(scheduler.apply_reconcile_state(reconcile_ok));
    assert!(
        !scheduler.is_paused_by_unconfirmed_limit(),
        "確定バックアップによる復旧後は未確定抑止が解除されるべきです"
    );

    let t2 = t1 + std::time::Duration::from_secs(7200);
    let next_due = recovered.backup.modified_unix + 7200;
    assert!(scheduler.should_attempt_backup(next_due, t2));
    let resumed = scheduler.execute_scheduled_attempt(&ctx.state).await;
    assert!(
        matches!(
            resumed,
            super::super::tasks::PeriodicBackupStepOutcome::Confirmed {
                retry_rotation: false,
                ..
            }
        ),
        "復旧後は定期バックアップが通常運転で確定成功するはずです: {resumed:?}"
    );
    let final_backups =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None).unwrap();
    assert_eq!(final_backups.len(), if cfg!(unix) { 1 } else { count_while_paused + 2 });

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn post_publish_failures_count_toward_unconfirmed_limit_and_retry_waits_from_completion() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("post_publish_and_completion_wait");
    cfg.backup_keep_count = 1;
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let owner_id = db::ensure_backup_owner_id(&ctx.state.pool).await.unwrap();

    // 旧世代を 1 件確定させる
    let first = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap().backup
    };
    let initial_ts = first.modified_unix;
    let mut scheduler = super::super::tasks::PeriodicBackupScheduler::new(Some(initial_ts), 3600);

    // 1) 公開後の親ディレクトリ同期失敗（0回目=pending同期, 1回目=本体公開後同期）が
    //    PostPublish として未確定上限に算入され、旧世代を消さないこと
    db::inject_dir_sync_failure_on_nth_call(&cfg.backup_dir, 1);
    let out_sync = scheduler.execute_scheduled_attempt(&ctx.state).await;
    assert_eq!(
        out_sync,
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded,
        "公開後の親同期失敗は未確定コピーとして上限へ算入されるべきです"
    );
    assert_eq!(scheduler.consecutive_unconfirmed_copies, 1);
    assert!(cfg.backup_dir.join(&first.filename).exists());

    // 2) 公開後の属性取得失敗も PostPublish として上限に算入され、2回連続で自動停止すること
    db::inject_next_post_publish_metadata_failure(&cfg.backup_dir);
    let out_meta = scheduler.execute_scheduled_attempt(&ctx.state).await;
    assert_eq!(
        out_meta,
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded,
        "公開後の属性取得失敗も未確定コピーとして上限へ算入されるべきです"
    );
    assert_eq!(scheduler.consecutive_unconfirmed_copies, 2);
    assert!(scheduler.is_paused_by_unconfirmed_limit());
    assert!(
        cfg.backup_dir.join(&first.filename).exists(),
        "公開後失敗時に旧世代を削除してはいけません"
    );
    let copies_after_post_publish =
        db::list_backups_for_owner(&cfg.backup_dir, &cfg.db_path, &owner_id, None)
            .unwrap()
            .len();
    assert_eq!(copies_after_post_publish, 3);

    // 3) 課題6: 時間のかかる失敗でも、待機時間は開始前ではなく完了時点から数えること
    let mut wait_scheduler = super::super::tasks::PeriodicBackupScheduler::new(Some(initial_ts), 3600);
    let started_at = tokio::time::Instant::now();
    // 処理に 1000 秒かかって完了したシナリオ
    let finished_at = started_at + std::time::Duration::from_secs(1000);
    wait_scheduler.apply_attempt_outcome(
        super::super::tasks::PeriodicBackupStepOutcome::UnconfirmedExcluded,
        finished_at,
    );
    assert!(
        !wait_scheduler.should_attempt_backup(
            initial_ts + 7200,
            finished_at + std::time::Duration::from_secs(1),
        ),
        "時間のかかる失敗の直後に再試行してはいけません（完了時点から待機すべきです）"
    );
    assert!(
        !wait_scheduler.should_attempt_backup(
            initial_ts + 7200,
            finished_at + std::time::Duration::from_secs(899),
        ),
        "完了時点から900秒未満では再試行してはいけません"
    );
    assert!(
        wait_scheduler.should_attempt_backup(
            initial_ts + 7200,
            finished_at + std::time::Duration::from_secs(900),
        ),
        "完了時点から900秒経過後は再試行可能になるべきです"
    );

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn backup_recolor_log_and_restored_board_color_stay_consistent_without_per_click_db_writes() {
    let (temp_dir, cfg) = temp_bootstrap_config("backup_recolor_consistency");
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    *ctx.state.phase_override.write() = Some(crate::season::SeasonPhase::Active);

    let season_id = ctx.state.current_season_id();
    let now_str = chrono::Utc::now().to_rfc3339();
    // ユーザーと勢力を作成
    let uid = sqlx::query(
        "INSERT INTO users (username, password_hash, faction_id, ap, created_at) VALUES ('recolor_u', 'hash', 1, 100, ?)",
    )
    .bind(&now_str)
    .execute(&ctx.state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let fid = sqlx::query(
        "INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (?, '再着色国', 1, ?, ?)",
    )
    .bind(season_id)
    .bind(uid)
    .bind(&now_str)
    .execute(&ctx.state.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    sqlx::query("UPDATE users SET faction_id = ? WHERE id = ?")
        .bind(fid)
        .bind(uid)
        .execute(&ctx.state.pool)
        .await
        .unwrap();

    // 盤面上の陸地セル (x, y) を探して自勢力・初期色1で配置し、初期状態をフラッシュ
    let (tx_x, tx_y) = {
        let mut board = ctx.state.board.write();
        let (w, h) = (board.width, board.height);
        let mut found = None;
        for y in 0..h {
            for x in 0..w {
                let idx = board.idx(x, y);
                let c = board.cells[idx];
                if c.is_land() {
                    let mut next = c;
                    next.faction_id = fid as u16;
                    next.layers = 1;
                    next.color_id = 1;
                    board.cells[idx] = next;
                    let cid = board.chunk_id(x, y);
                    board.mark_chunk_dirty_ids(&[cid]);
                    found = Some((x as u16, y as u16));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        found.expect("陸地セルが見つかりませんでした")
    };
    ctx.state.flush_dirty_chunks().await.unwrap();

    // 1) flush_dirty_chunks() を呼ばない状態で再着色（クールダウン明け・ログ記録回）を実行し、色1 -> 色9へ変更
    let recolor_msg1 = crate::protocol::ClientActionMsg {
        x: tx_x,
        y: tx_y,
        mode: crate::board::ActionMode::Recolor,
        color_id: 9,
        confirm_war: None,
        expected_faction_id: Some(fid as u16),
        condition: None,
    };
    let resp1 = crate::ws::process_cell_action_for_user(&ctx.state, "127.0.0.1", uid, recolor_msg1).await;
    assert_eq!(resp1[1], crate::protocol::STATUS_OK);

    // 2) flush_dirty_chunks() 前にオンラインバックアップを撮った場合（flush と VACUUM INTO の間の割り込みを模擬）:
    //    毎クリックのDB書き込みを行わないため、ログも新色も未保存で「ログなし・旧色(1)」として一致する
    let backup1 = db::create_timestamped_backup_with_shutdown_classified(
        &ctx.state.pool,
        &cfg.backup_dir,
        0,
        None,
        None,
    )
    .await
    .unwrap()
    .backup;
    let backup1_path = cfg.backup_dir.join(&backup1.filename);
    let backup1_pool = db::init_db(&backup1_path).await.unwrap();
    let log_count1: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'territory' AND summary LIKE '%色変更'",
    )
    .bind(season_id)
    .fetch_one(&backup1_pool)
    .await
    .unwrap();
    let (restored1, _) = db::load_existing_board_only(&backup1_pool, season_id)
        .await
        .unwrap()
        .expect("バックアップから盤面を復元できるべきです");
    assert_eq!(log_count1, 0, "未フラッシュの再着色ログは盤面色より先にバックアップへ出ないべきです");
    assert_eq!(
        restored1.cells[restored1.idx(tx_x as usize, tx_y as usize)].color_id,
        1,
        "未フラッシュ時点のバックアップではログなし・旧色(1)で一致するべきです"
    );
    backup1_pool.close().await;

    // 3) create_db_backup()（内部で flush_dirty_chunks() が盤面チャンクと再着色ログを同一TXで保存）後は
    //    「ログあり(1件)・変更後の色(9)」で完全一致する
    let backup2 = {
        let _g = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap().backup
    };
    let backup2_path = cfg.backup_dir.join(&backup2.filename);
    let backup2_pool = db::init_db(&backup2_path).await.unwrap();
    let log_count2: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'territory' AND summary LIKE '%色変更'",
    )
    .bind(season_id)
    .fetch_one(&backup2_pool)
    .await
    .unwrap();
    let (restored2, _) = db::load_existing_board_only(&backup2_pool, season_id)
        .await
        .unwrap()
        .expect("バックアップ2から盤面を復元できるべきです");
    assert_eq!(log_count2, 1, "フラッシュ後のバックアップには再着色ログが1件含まれるべきです");
    assert_eq!(
        restored2.cells[restored2.idx(tx_x as usize, tx_y as usize)].color_id,
        9,
        "再着色ログが記録されたバックアップの復元盤面色は変更後の色(9)と一致するべきです"
    );
    backup2_pool.close().await;

    // 4) 60秒クールダウン内の2回目再着色（色9 -> 色12）も毎クリックDB書き込みを行わない
    let recolor_msg2 = crate::protocol::ClientActionMsg {
        x: tx_x,
        y: tx_y,
        mode: crate::board::ActionMode::Recolor,
        color_id: 12,
        confirm_war: None,
        expected_faction_id: Some(fid as u16),
        condition: None,
    };
    let resp2 = crate::ws::process_cell_action_for_user(&ctx.state, "127.0.0.1", uid, recolor_msg2).await;
    assert_eq!(resp2[1], crate::protocol::STATUS_OK);
    let (db_board_before_flush, _) = db::load_existing_board_only(&ctx.state.pool, season_id)
        .await
        .unwrap()
        .expect("DBから盤面を読み込めるべきです");
    assert_eq!(
        db_board_before_flush.cells[db_board_before_flush.idx(tx_x as usize, tx_y as usize)]
            .color_id,
        9,
        "クールダウン内の再着色は毎クリックのDB書き込みを行わず定期フラッシュへ委譲されるべきです"
    );

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn backup_pre_flush_aborts_on_shutdown_while_waiting_for_client_meta_lock() {
    let (temp_dir, cfg) = temp_bootstrap_config("backup_pre_flush_shutdown");
    let backup_dir = cfg.backup_dir.clone();
    std::fs::create_dir_all(&backup_dir).unwrap();
    let ctx = bootstrap_server(cfg).await.unwrap();
    let season_id = ctx.state.current_season_id();
    let map_gen = ctx.state.map_generation.load(std::sync::atomic::Ordering::Acquire);

    // 保留中の接続メタを用意し、別タスクで client_meta_flush_lock を保持して待機状態を再現する
    let uid: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, password_hash, ap, faction_id, created_at)
         VALUES ('meta_wait_user', 'hash', 100, 0, ?)
         RETURNING id",
    )
    .bind(crate::db::now_rfc3339())
    .fetch_one(&ctx.state.pool)
    .await
    .unwrap();
    ctx.state.record_user_client_meta(
        uid,
        season_id,
        map_gen,
        Some("203.0.113.10".to_string()),
        Some("test-agent".to_string()),
    );

    let meta_guard = ctx.state.client_meta_flush_lock.write().await;
    let state_bg = std::sync::Arc::clone(&ctx.state);
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let started_bg = std::sync::Arc::clone(&started);
    let backup_task = tokio::spawn(async move {
        let _backup_guard = state_bg.db_backup_lock.lock().await;
        started_bg.notify_one();
        state_bg.create_db_backup_classified().await
    });

    started.notified().await;
    assert!(
        ctx.state.db_backup_lock.try_lock().is_err(),
        "バックアップタスクが db_backup_lock を保持すべき"
    );
    // dirty chunk がないため flush_dirty_chunks_locked を即通過し、client_meta_flush_lock 待ちで停止する
    // 停止通知を送る前は meta_guard 保持のため完了しないことを確認する
    assert!(
        !backup_task.is_finished(),
        "client_meta_flush_lock 保持中はバックアップが完了しないべき"
    );

    // 待機中のまま停止通知を送り、meta_guard を保持したまま PrePublish で終了しロック解放されることを確認
    ctx.state.trigger_shutdown();
    let res = tokio::time::timeout(std::time::Duration::from_secs(5), backup_task)
        .await
        .expect("停止通知でバックアップ前フラッシュのロック待機が中断されるべき")
        .expect("バックアップタスクがパニックしないべき");
    assert!(
        matches!(res, Err(crate::db::BackupCreateError::PrePublish(_))),
        "停止中断時は PrePublish エラーを返すべき: {res:?}"
    );
    assert!(
        ctx.state.db_backup_lock.try_lock().is_ok(),
        "PrePublish 終了直後に db_backup_lock が解放されているべき"
    );
    assert!(
        !ctx.state.pending_client_meta.is_empty(),
        "中断された接続メタは終了時フラッシュのため未保存キューに残るべき"
    );
    let backup_entries = std::fs::read_dir(&backup_dir)
        .map(|it| it.count())
        .unwrap_or(0);
    assert_eq!(backup_entries, 0, "停止中断時はバックアップコピーを作成しないべき");

    // ロック解放後の終了時フラッシュで未保存データが DB へ保存されることを確認
    drop(meta_guard);
    assert_eq!(ctx.state.flush_pending_client_meta().await.unwrap(), 1);
    let saved_ip: Option<String> = sqlx::query_scalar("SELECT last_ip FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&ctx.state.pool)
        .await
        .unwrap();
    assert_eq!(saved_ip.as_deref(), Some("203.0.113.10"));

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

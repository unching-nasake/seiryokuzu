use super::*;

#[tokio::test]
async fn admin_db_backup_endpoints_validate_auth_memory_db_and_cooldown() {
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 1. :memory: DB では未認証 401、認証後は 400 Bad Request
    let mem_pool = init_memory_db().await.unwrap();
    let mem_state = Arc::new(AppState::new(
        test_config(),
        mem_pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let now = crate::db::now_rfc3339();
    let adm_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_bk_mem"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&mem_state.pool)
        .await
        .unwrap();
    let unauth = admin_list_db_backups(ConnectInfo(addr), State(mem_state.clone()), HeaderMap::new()).await;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let mut mem_headers = HeaderMap::new();
    mem_headers.insert("x-admin-token", HeaderValue::from_static("adm_bk_mem"));
    let mem_create = admin_create_db_backup(ConnectInfo(addr), State(mem_state.clone()), mem_headers).await;
    assert_eq!(mem_create.status(), StatusCode::BAD_REQUEST);

    // 2. ファイル DB では作成 200 -> 一覧取得 200 -> 連続実行 429
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_api_backup_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("game.db");
    let backup_dir = tmp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();
    let file_pool = crate::db::init_db(&db_path).await.unwrap();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch(?))")
        .bind(hash_session_token("adm_bk_file"))
        .bind(&now)
        .bind(&adm_exp)
        .execute(&file_pool)
        .await
        .unwrap();
    let mut cfg = test_config();
    cfg.db_path = db_path;
    cfg.backup_dir = backup_dir;
    cfg.backup_keep_count = 3;
    let file_state = Arc::new(AppState::new(
        cfg,
        file_pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut file_headers = HeaderMap::new();
    file_headers.insert("x-admin-token", HeaderValue::from_static("adm_bk_file"));

    file_state.board.read().mark_chunk_dirty_ids(&[0]);
    sqlx::query("CREATE TRIGGER fail_backup BEFORE INSERT ON chunks BEGIN SELECT RAISE(FAIL, 'test'); END")
        .execute(&file_state.pool).await.unwrap();
    let failed = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(failed.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], "backup_pre_publish_failed");
    assert!(crate::db::list_backups(&file_state.config.backup_dir).unwrap().is_empty());
    sqlx::query("DROP TRIGGER fail_backup").execute(&file_state.pool).await.unwrap();

    let created_resp = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(created_resp.status(), StatusCode::OK);
    let created_body = axum::body::to_bytes(created_resp.into_body(), 1024 * 1024).await.unwrap();
    let created_json: serde_json::Value = serde_json::from_slice(&created_body).unwrap();
    assert_eq!(created_json["ok"], true);
    assert!(created_json["backup"]["filename"].as_str().is_some());
    if cfg!(unix) {
        assert_eq!(created_json["auto_prune_applied"], true);
        assert!(created_json["auto_prune_skipped_reason"].is_null());
        assert_eq!(created_json["manual_prune_required"], false);
    } else {
        assert_eq!(created_json["auto_prune_applied"], false);
        assert_eq!(created_json["manual_prune_required"], true);
        let skip_reason = created_json["auto_prune_skipped_reason"].as_str().unwrap_or("");
        assert!(
            skip_reason.contains("非Unix") && skip_reason.contains("手動"),
            "非Unix環境の作成応答に自動整理見送り理由と手動整理案内が含まれること: {}",
            skip_reason
        );
    }

    let list_resp = admin_list_db_backups(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_body = axum::body::to_bytes(list_resp.into_body(), 1024 * 1024).await.unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_body).unwrap();
    assert_eq!(list_json["backups"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["keep_count"], 3);
    if cfg!(unix) {
        assert_eq!(list_json["auto_prune_enabled"], true);
        assert!(list_json["auto_prune_disabled_reason"].is_null());
        assert_eq!(list_json["manual_prune_required"], false);
    } else {
        assert_eq!(list_json["auto_prune_enabled"], false);
        assert_eq!(list_json["manual_prune_required"], true);
        let disabled_reason = list_json["auto_prune_disabled_reason"].as_str().unwrap_or("");
        assert!(
            disabled_reason.contains("非Unix") && disabled_reason.contains("手動"),
            "非Unix環境の一覧応答に保持上限が自動適用されない理由と手動整理案内が含まれること: {}",
            disabled_reason
        );
    }

    let second_resp = admin_create_db_backup(ConnectInfo(addr), State(file_state.clone()), file_headers.clone()).await;
    assert_eq!(second_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let body = axum::body::to_bytes(second_resp.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(error["error"].as_str().unwrap().starts_with("DBバックアップの作成は30秒に1回までです"), "{error}");

    // 世代整理のみ再試行するエンドポイントは30秒コピー用クールダウン中でも新規コピーを増やさず整理だけ実行できる
    let owner_id = crate::db::load_backup_owner_id(&file_state.pool).await.unwrap().unwrap();
    let ns_tag = crate::db::backup_namespace_tag(&owner_id, &file_state.config.db_path);
    for i in 1..=3 {
        let old = file_state
            .config
            .backup_dir
            .join(format!("seiryokuzu_backup_{ns_tag}_2020010{i}_000000_000.db"));
        std::fs::write(&old, b"excess-old").unwrap();
    }
    let rotate_resp = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers.clone(),
    )
    .await;
    assert_eq!(rotate_resp.status(), StatusCode::OK);
    let rotate_body = axum::body::to_bytes(rotate_resp.into_body(), 1024 * 1024).await.unwrap();
    let rotate_json: serde_json::Value = serde_json::from_slice(&rotate_body).unwrap();
    assert_eq!(rotate_json["ok"], true);
    assert_eq!(rotate_json["deleted"], 1);
    let after_rotate = crate::db::list_backups_for_owner(
        &file_state.config.backup_dir,
        &file_state.config.db_path,
        &owner_id,
        None,
    )
    .unwrap();
    assert_eq!(after_rotate.len(), 3, "新規コピーを増やさず保持上限3件に整理されること");

    // 帰属未確認の旧形式（DB内IDだけのタグ・タグなし旧形式）は unverified_legacy_backups として別表示され、
    // 他環境の現行形式は混入せず、世代整理でも自動で移動・削除されないこと
    let legacy_owner_only = file_state
        .config
        .backup_dir
        .join(format!("seiryokuzu_backup_{owner_id}_20240101_000000_000.db"));
    let legacy_untagged = file_state
        .config
        .backup_dir
        .join("seiryokuzu_backup_20230101_000000_000.db");
    let other_env_v2 = file_state
        .config
        .backup_dir
        .join("seiryokuzu_backup_deadbeefcafe_20250101_000000_000.db");
    std::fs::write(&legacy_owner_only, b"legacy-owner-tag").unwrap();
    std::fs::write(&legacy_untagged, b"legacy-untagged").unwrap();
    std::fs::write(&other_env_v2, b"other-env").unwrap();

    let list_with_legacy = admin_list_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers.clone(),
    )
    .await;
    assert_eq!(list_with_legacy.status(), StatusCode::OK);
    let legacy_body = axum::body::to_bytes(list_with_legacy.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let legacy_json: serde_json::Value = serde_json::from_slice(&legacy_body).unwrap();
    assert_eq!(legacy_json["backups"].as_array().unwrap().len(), 3);
    let unverified: Vec<&str> = legacy_json["unverified_legacy_backups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["filename"].as_str().unwrap())
        .collect();
    assert_eq!(unverified.len(), 2);
    assert!(unverified.contains(&format!("seiryokuzu_backup_{owner_id}_20240101_000000_000.db").as_str()));
    assert!(unverified.contains(&"seiryokuzu_backup_20230101_000000_000.db"));
    assert!(!unverified.contains(&"seiryokuzu_backup_deadbeefcafe_20250101_000000_000.db"));

    // 整理を実行しても帰属未確認の旧形式や他環境ファイルは自動で移動・削除されないこと
    let rotate_again = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        file_headers,
    )
    .await;
    assert_eq!(rotate_again.status(), StatusCode::OK);
    assert!(legacy_owner_only.exists(), "旧DB内IDタグ形式は自動削除されてはいけません");
    assert!(legacy_untagged.exists(), "タグなし旧形式は自動削除されてはいけません");
    assert!(other_env_v2.exists(), "他環境の現行バックアップは自動削除されてはいけません");

    // 保護情報の確定に失敗した場合は partial_reason=protection_commit_failed / can_retry_rotation=false を返し、
    // 整理のみの再試行を拒否してファイルも削除しないこと
    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_next_protected_commit_failure(&file_state.config.backup_dir, &ns_tag);
    let commit_fail_resp = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(commit_fail_resp.status(), StatusCode::OK);
    let commit_fail_body = axum::body::to_bytes(commit_fail_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let commit_fail_json: serde_json::Value = serde_json::from_slice(&commit_fail_body).unwrap();
    assert_eq!(commit_fail_json["partial"], true);
    assert_eq!(commit_fail_json["partial_reason"], "protection_commit_failed");
    assert_eq!(commit_fail_json["can_retry_rotation"], false);
    assert!(commit_fail_json["warning"].as_str().unwrap().contains("新規バックアップ"));
    let created_uncommitted = commit_fail_json["backup"]["filename"].as_str().unwrap().to_string();

    let blocked_rotate = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(blocked_rotate.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(file_state.config.backup_dir.join(&created_uncommitted).exists());

    // 保護記録の最終同期（リネーム後の同期）に失敗した場合も、可視の committed: が残って整理APIが通ってはいけない
    let old_extra = file_state
        .config
        .backup_dir
        .join(format!("seiryokuzu_backup_{ns_tag}_20190101_000000_000.db"));
    std::fs::write(&old_extra, b"keep-until-confirmed").unwrap();
    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_dir_sync_failure_on_nth_call(&file_state.config.backup_dir, 2);
    let sync_fail_resp = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(sync_fail_resp.status(), StatusCode::OK);
    let sync_fail_body = axum::body::to_bytes(sync_fail_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let sync_fail_json: serde_json::Value = serde_json::from_slice(&sync_fail_body).unwrap();
    assert_eq!(sync_fail_json["partial"], true);
    assert_eq!(sync_fail_json["partial_reason"], "protection_commit_failed");
    assert_eq!(sync_fail_json["can_retry_rotation"], false);
    assert!(old_extra.exists(), "最終同期失敗時は旧コピーを削除してはいけません");

    // 直後に手動整理 API や別プロセスの整理再試行を呼んでも、保護未確認のため削除されないこと
    // 先行10件の共通IP制限が、ここからの整理と公開後エラーの検証に干渉しないようにする。
    let addr = SocketAddr::from(([127, 0, 0, 2], addr.port()));
    let before_rotate = crate::db::list_backups(&file_state.config.backup_dir).unwrap();
    let rotate_after_sync_fail = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    let status = rotate_after_sync_fail.status();
    let body = axum::body::to_bytes(rotate_after_sync_fail.into_body(), 4096).await.unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{}", String::from_utf8_lossy(&body));
    // APIの500本文は汎用メッセージのため、同じ状態で整理処理の失敗理由も確認する。
    let reason = file_state.retry_db_backup_rotation().await.unwrap_err();
    assert!(reason.contains("未確定"), "{reason}");
    assert!(old_extra.exists());
    for backup in before_rotate {
        assert!(file_state.config.backup_dir.join(&backup.filename).is_file(), "{}", backup.filename);
    }
    let ext_rotate_err = crate::db::rotate_backups_with_committed_protection(
        &file_state.config.backup_dir,
        &file_state.config.db_path,
        &owner_id,
        None,
        1,
    )
    .unwrap_err();
    assert!(ext_rotate_err.contains("未確定"), "{ext_rotate_err}");
    assert!(old_extra.exists());

    *file_state.db_backup_cooldown.lock() = None;
    crate::db::inject_next_post_publish_metadata_failure(&file_state.config.backup_dir);
    let failed = admin_create_db_backup(
        ConnectInfo(addr),
        State(file_state.clone()),
        auth_headers("adm_bk_file"),
    )
    .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(failed.into_body(), 4096).await.unwrap();
    let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["code"], "backup_post_publish_failed");
    assert!(error["error"].as_str().unwrap().contains("未確定"));
    assert!(old_extra.exists());

    file_state.pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn admin_rotate_db_backups_keeps_backup_lock_until_finished_after_request_timeout() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "seiryokuzu_rotate_cancel_{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let db_path = tmp_dir.join("main.db");
    let backup_dir = tmp_dir.join("backups");
    std::fs::create_dir_all(&backup_dir).unwrap();

    // 1) DB と初回バックアップを作成し、整理対象の余剰旧世代を配置する
    let pool = crate::db::init_db(&db_path).await.unwrap();
    let created = crate::db::create_timestamped_backup(&pool, &backup_dir, 1)
        .await
        .unwrap()
        .backup;
    let owner_id = crate::db::load_backup_owner_id(&pool)
        .await
        .unwrap()
        .unwrap();
    let ns_tag = crate::db::backup_namespace_tag(&owner_id, &db_path);
    let excess_old = backup_dir.join(format!("seiryokuzu_backup_{ns_tag}_20200101_000000_000.db"));
    std::fs::write(&excess_old, b"old-excess").unwrap();

    let mut cfg = test_config();
    cfg.db_path = db_path.clone();
    cfg.backup_dir = backup_dir.clone();
    cfg.backup_keep_count = 1;
    let state = Arc::new(AppState::new(
        cfg,
        pool,
        Board::from_terrain(100, 100, &vec![1u8; 100 * 100]),
        MapGenParams::default_with_seed(1),
        1,
    ));
    let token = "adm_rotate_cancel";
    state
        .cache_admin_session(token.to_string(), "admin".to_string(), Utc::now().timestamp() + 3600)
        .await;
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
    let headers = auth_headers(token);

    // 2) 認証通過後に整理タスクが db_backup_lock を取得して一時停止したことをテスト用通知で決定的に同期する
    let entered_lock = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    *state.backup_rotate_test_hook.lock() = Some(crate::state::BackupRotateTestHook {
        entered_lock: Arc::clone(&entered_lock),
        release: Arc::clone(&release),
    });

    let entered_wait = entered_lock.notified();
    tokio::pin!(entered_wait);
    let st_req = Arc::clone(&state);
    let hdr_req = headers.clone();
    let mut rotate_fut = Box::pin(async move {
        admin_rotate_db_backups(ConnectInfo(addr), State(st_req), hdr_req).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            _ = &mut rotate_fut => panic!("整理停止中にハンドラが完了してはいけません"),
            _ = &mut entered_wait => {}
        }
    })
    .await
    .expect("認証通過後に整理タスクがロック取得地点へ到達するはずです");

    // 3) 整理が停止している状態でリクエストタイムアウトを模擬してハンドラ Future のみを中断・破棄する
    drop(rotate_fut);
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }

    // 中断後も整理処理が終わるまで db_backup_lock が保持され、次の作成・整理が並行できないこと
    assert!(
        state.db_backup_lock.try_lock().is_err(),
        "リクエスト中断後も整理処理完了まで db_backup_lock が保持されるべきです"
    );

    // 4) 整理タスクを再開させると、終了後にロックが解放されて余剰旧世代が削除される
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let _g = state.db_backup_lock.lock().await;
    })
    .await
    .expect("整理処理完了後に db_backup_lock が解放されるべきです");

    assert!(!excess_old.exists(), "余剰旧世代が削除されていること");
    assert!(backup_dir.join(&created.filename).exists(), "保護対象コピーは維持されること");

    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn admin_create_db_backup_rejects_memory_db_and_enforces_cooldown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg = test_config();
    cfg.db_path = std::path::PathBuf::from(":memory:");
    let state = Arc::new(AppState::new(cfg, pool, board, params, 1));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    let now = crate::db::now_rfc3339();
    let exp_dt = chrono::Utc::now() + chrono::Duration::seconds(ADMIN_SESSION_TTL_SECS);
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("adm_bak_tok"))
    .bind("admin")
    .bind(&now)
    .bind(exp_dt.timestamp())
    .execute(&state.pool)
    .await
    .unwrap();

    let mut hdrs = HeaderMap::new();
    hdrs.insert("x-admin-token", HeaderValue::from_static("adm_bak_tok"));

    // :memory: DB は 400 Bad Request で拒否
    let resp_mem = admin_create_db_backup(ConnectInfo(addr), State(state.clone()), hdrs.clone()).await;
    assert_eq!(resp_mem.status(), StatusCode::BAD_REQUEST);

    // ファイル DB パスかつクールダウン中は 429 Too Many Requests で拒否
    let pool2 = init_memory_db().await.unwrap();
    let board2 = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let mut cfg2 = test_config();
    cfg2.db_path = std::path::PathBuf::from("data/dummy_backup_test.db");
    let state2 = Arc::new(AppState::new(cfg2, pool2, board2, MapGenParams::default_with_seed(1), 1));
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, ?, ?, ?)",
    )
    .bind(hash_session_token("adm_bak_tok2"))
    .bind("admin")
    .bind(&now)
    .bind(exp_dt.timestamp())
    .execute(&state2.pool)
    .await
    .unwrap();
    *state2.db_backup_cooldown.lock() = Some(std::time::Instant::now());
    let mut hdrs2 = HeaderMap::new();
    hdrs2.insert("x-admin-token", HeaderValue::from_static("adm_bak_tok2"));
    let resp_cd = admin_create_db_backup(ConnectInfo(addr), State(state2), hdrs2).await;
    assert_eq!(resp_cd.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn explicit_backup_id_preserves_listing_when_legacy_id_is_unreadable() {
    let dir = std::env::temp_dir().join(format!("legacy_id_{}", rand::random::<u64>()));
    let mut cfg = test_config();
    cfg.db_path = dir.join("game.db");
    cfg.backup_dir = dir.join("backups");
    cfg.backup_instance_id = Some("abcdef123456".into());
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let pool = crate::db::init_db(&cfg.db_path).await.unwrap();
    let session = rand::random::<u64>().to_string();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, unixepoch()+3600)")
        .bind(hash_session_token(&session))
        .bind(crate::db::now_rfc3339())
        .execute(&pool).await.unwrap();
    let owner = crate::db::ensure_backup_owner_id(&pool).await.unwrap();
    let tag = crate::db::backup_namespace_tag_for_deploy(
        &owner, cfg.backup_instance_id.as_deref().unwrap(), &cfg.db_path,
    );
    let current = format!("seiryokuzu_backup_{tag}_20260101_000000_000.db");
    let known = "seiryokuzu_backup_20250101_000000_000.db";
    let unknown = "seiryokuzu_backup_0123456789abcdef_20240101_000000_000.db";
    for name in [current.as_str(), known, unknown] {
        std::fs::write(cfg.backup_dir.join(name), b"backup").unwrap();
    }
    std::fs::write(dir.join(".seiryokuzu_deploy_id"), [0xff]).unwrap();
    let state = Arc::new(AppState::new(
        cfg, pool, Board::from_terrain(100, 100, &vec![1u8; 100 * 100]), MapGenParams::default_with_seed(1), 1,
    ));
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_str(&session).unwrap());
    let resp = admin_list_db_backups(
        ConnectInfo("127.0.0.1:12345".parse().unwrap()), State(state.clone()), headers,
    ).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["backups"].as_array().unwrap().len(), 1);
    assert_eq!(json["backups"][0]["filename"], current);
    assert_eq!(json["unverified_legacy_backups"].as_array().unwrap().len(), 1);
    assert_eq!(json["unverified_legacy_backups"][0]["filename"], known);
    assert!(json["legacy_warning"].as_str().unwrap().contains("16桁"));
    crate::db::rotate_backups_for_owner(
        &state.config.backup_dir, &state.config.db_path, &owner,
        state.config.backup_instance_id.as_deref(), 1, Some(&current),
    ).unwrap();
    assert!(state.config.backup_dir.join(unknown).exists());
    state.pool.close().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn admin_rotate_db_backups_checks_session_header_and_reauthorizes_after_lock() {
    let dir = std::env::temp_dir().join(format!("rotate_auth_{}", rand::random::<u64>()));
    let mut cfg = test_config();
    cfg.db_path = dir.join("game.db");
    cfg.backup_dir = dir.join("backups");
    cfg.backup_keep_count = 1;
    cfg.backup_instance_id = Some("rotauth12345".into());
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    let pool = crate::db::init_db(&cfg.db_path).await.unwrap();
    let owner = crate::db::ensure_backup_owner_id(&pool).await.unwrap();
    let tag = crate::db::backup_namespace_tag_for_deploy(
        &owner,
        cfg.backup_instance_id.as_deref().unwrap(),
        &cfg.db_path,
    );
    let board = Board::from_terrain(50, 50, &vec![1u8; 2500]);
    let state = Arc::new(AppState::new(
        cfg.clone(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();

    // 保持数(1)を超えるバックアップ世代ファイルを2つ作成
    let f1 = cfg
        .backup_dir
        .join(format!("seiryokuzu_backup_{tag}_20260101_000001_000.db"));
    let f2 = cfg
        .backup_dir
        .join(format!("seiryokuzu_backup_{tag}_20260101_000002_000.db"));
    std::fs::write(&f1, b"b1").unwrap();
    std::fs::write(&f2, b"b2").unwrap();

    let exp = Utc::now().timestamp() + 3600;
    for tok in ["adm_rot_a", "adm_rot_b"] {
        sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin', ?, ?)")
            .bind(hash_session_token(tok))
            .bind(crate::db::now_rfc3339())
            .bind(exp)
            .execute(&state.pool)
            .await
            .unwrap();
        state.cache_admin_session(tok.into(), "admin".into(), exp).await;
    }

    // 1) 画面セッション不一致 (X-Admin-Session-Id) は 409 で拒否されファイルは削除されない
    let mut mismatch_headers = HeaderMap::new();
    mismatch_headers.insert("x-admin-token", HeaderValue::from_static("adm_rot_b"));
    mismatch_headers.insert(
        "x-admin-session-id",
        HeaderValue::from_str(&admin::admin_session_id("adm_rot_a")).unwrap(),
    );
    let mismatch_resp = admin_rotate_db_backups(
        ConnectInfo(addr),
        State(state.clone()),
        mismatch_headers,
    )
    .await;
    assert_eq!(mismatch_resp.status(), StatusCode::CONFLICT);
    let mismatch_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(mismatch_resp.into_body(), usize::MAX).await.unwrap(),
    )
    .unwrap();
    assert_eq!(mismatch_json["code"], "admin_session_changed");
    assert!(f1.exists() && f2.exists());

    // 2) db_backup_lock 待ちの間にセッション失効したら、ロック取得後の再認可で 401 となり削除しない
    let mut ok_headers = HeaderMap::new();
    ok_headers.insert("x-admin-token", HeaderValue::from_static("adm_rot_a"));
    ok_headers.insert(
        "x-admin-session-id",
        HeaderValue::from_str(&admin::admin_session_id("adm_rot_a")).unwrap(),
    );
    let held_guard = state.db_backup_lock.lock().await;
    let st_rot = Arc::clone(&state);
    let rot_task = tokio::spawn(async move {
        admin_rotate_db_backups(ConnectInfo(addr), State(st_rot), ok_headers).await
    });

    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.wait_for_admin_lock_waits(1),
    )
    .await
    .expect("バックアップ整理タスクがロック待ちに到達しませんでした");

    let tok_hash = hash_session_token("adm_rot_a");
    sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
        .bind(&tok_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    state.invalidate_admin_session(&tok_hash);
    drop(held_guard);

    let rot_resp = rot_task.await.unwrap();
    assert_eq!(rot_resp.status(), StatusCode::UNAUTHORIZED);
    assert!(f1.exists() && f2.exists(), "失効後の整理でバックアップが削除されてはいけません");

    state.pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

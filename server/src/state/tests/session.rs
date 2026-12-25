use super::super::*;
use super::helpers::*;
use crate::db::init_memory_db;

#[test]
fn cached_session_checks_expiry_after_reading_the_entry() {
    let cache = DashMap::new();
    for (now, expected) in [(99, Some((1, 100))), (100, None), (101, None)] {
        cache.insert("key".to_owned(), (1, 100));
        let hit = session::active_cached_session(&cache, "key", || {
            // 時刻を取得した時点で対象の読み取りロックを保持していること。
            assert!(cache.try_get_mut("key").is_locked());
            now
        });
        assert_eq!(hit, expected);
        assert_eq!(cache.contains_key("key"), expected.is_some());
    }
}

#[tokio::test]
async fn full_cache_evicts_only_earliest_tenth_including_expiry_ties() {
    let state = AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1; 2500]), MapGenParams::default_with_seed(1), 1);
    for i in 0..MAX_SESSION_CACHE_ENTRIES {
        state.session_cache.insert(i.to_string(), (i as i64, if i == 0 { i64::MAX - 1 } else { i64::MAX }));
    }
    state.cache_user_session("fresh".into(), 42, i64::MAX);
    assert_eq!(state.session_cache.len(), MAX_SESSION_CACHE_ENTRIES * 9 / 10 + 1);
    assert!(!state.session_cache.contains_key("0"));
    assert!(state.session_cache.contains_key(&crate::auth::hash_session_token("fresh")));
}

#[tokio::test]
async fn expired_sessions_are_rejected_and_deleted() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }

    let now_str = Utc::now().to_rfc3339();
    let expired_str = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_exp', 'h', 30, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, 1, unixepoch(?), ?)")
        .bind(crate::auth::hash_session_token("tok_exp"))
        .bind(&expired_str)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, expires_at_unix, created_at) VALUES (?, 'admin', unixepoch(?), ?)")
        .bind(crate::auth::hash_session_token("adm_exp"))
        .bind(&expired_str)
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    assert_eq!(state.resolve_active_user_session("tok_exp").await, None);
    assert_eq!(state.resolve_active_admin_session("adm_exp").await.unwrap(), None);

    // 期限切れセッションが削除され、再延長されていないことを確認
    let user_cnt: i64 = sqlx::query("SELECT COUNT(*) AS cnt FROM sessions WHERE token = ?")
        .bind(crate::auth::hash_session_token("tok_exp"))
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("cnt");
    let admin_cnt: i64 = sqlx::query("SELECT COUNT(*) AS cnt FROM admin_sessions WHERE token = ?")
        .bind(crate::auth::hash_session_token("adm_exp"))
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("cnt");
    assert_eq!(user_cnt, 0);
    assert_eq!(admin_cnt, 0);
}

#[tokio::test]
async fn user_session_keeps_fixed_expiry_in_db_cache_and_ws() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'slide_u', 'h', 100, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1) 残り6日でも延長しない
    let fresh_exp_dt = now + chrono::Duration::days(6);
    let fresh_exp = fresh_exp_dt.timestamp();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
        .bind(crate::auth::hash_session_token("tok_fresh"))
        .bind(&now_str)
        .bind(fresh_exp)
        .execute(&state.pool)
        .await
        .unwrap();
    let (uid1, exp1) = state
        .resolve_active_user_session_with_expiry("tok_fresh")
        .await
        .unwrap();
    assert_eq!(uid1, 1);
    assert_eq!(exp1, fresh_exp);

    // 2) 残り2日のセッションも DB・キャッシュ・既存 WS で同じ期限を維持する
    let near_exp_dt = now + chrono::Duration::days(2);
    let near_exp = near_exp_dt.timestamp();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
        .bind(crate::auth::hash_session_token("tok_near"))
        .bind(&now_str)
        .bind(near_exp)
        .execute(&state.pool)
        .await
        .unwrap();
    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::channel(4);
    let ws_handle = state.register_ws_user_sender_tracked(
        1,
        "tok_near".to_string(),
        near_exp,
        ws_tx,
        Arc::new(AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );
    assert_eq!(state.send_event_to_user(1, b"queued".to_vec()), 1);
    assert_eq!(ws_rx.try_recv().unwrap().as_ref(), b"queued");
    assert!(ws_handle.can_send_direct(near_exp - 1));
    assert!(!ws_handle.can_send_direct(near_exp));
    let (uid2, exp2) = state
        .resolve_active_user_session_with_expiry("tok_near")
        .await
        .unwrap();
    assert_eq!(uid2, 1);
    assert_eq!(exp2, near_exp);
    assert_eq!(state.try_verify_active_user_session_readonly("tok_near").await.unwrap(), Some(1));
    assert_eq!(state.resolve_active_user_session_with_expiry("tok_near").await, Some((1, near_exp)));
    let tok_near_hash = crate::auth::hash_session_token("tok_near");
    let db_exp: i64 = sqlx::query_scalar("SELECT expires_at_unix FROM sessions WHERE token = ?")
        .bind(&tok_near_hash)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(db_exp, exp2);
    assert_eq!(state.ws_user_senders.get(&1).unwrap()[0].expires_at_unix, near_exp);
    assert!(!ws_handle.can_send_direct(near_exp));
    assert_eq!(state.send_event_to_user(1, b"ping".to_vec()), 1);
    assert_eq!(ws_rx.try_recv().unwrap().as_ref(), b"ping");

    // 旧版の延長済みセッションも発行から7日で失効する。
    for (token, days) in [("legacy", 6), ("boundary", 7)] {
        let issued = now - chrono::Duration::days(days);
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
            .bind(crate::auth::hash_session_token(token))
            .bind(issued.to_rfc3339())
            .bind(near_exp)
            .execute(&state.pool)
            .await
            .unwrap();
        let expected = (days < 7).then_some((1, issued.timestamp() + 7 * 86400));
        assert_eq!(state.try_verify_active_user_session_readonly(token).await.unwrap(), expected.map(|v| v.0));
        assert_eq!(state.resolve_active_user_session_with_expiry(token).await, expected);
    }
}

#[tokio::test]
async fn session_cache_epoch_blocks_resurrection_and_clears_ws_senders() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let epoch_before = state.current_session_cache_epoch();
    let (tx, _rx) = mpsc::channel(4);
    state.register_ws_user_sender(42, "tok".to_string(), tx);

    state.invalidate_user_sessions_by_uid(42);
    state.cache_user_session_if_epoch(
        "stale_tok".to_string(),
        42,
        Utc::now().timestamp() + 3600,
        epoch_before,
    );

    assert!(
        state.session_cache.is_empty(),
        "失効後の古い epoch によるセッション再登録は拒否されるべきです"
    );
    assert!(
        !state.ws_user_senders.contains_key(&42),
        "ユーザー単位失効時に該当ユーザーの WS 送信チャネルも解除されるべきです"
    );
}

#[tokio::test]
async fn invalidate_user_session_removes_only_matching_token_ws_sender() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx_a, _rx_a) = mpsc::channel(4);
    let (tx_b, _rx_b) = mpsc::channel(4);
    let conn_a = state.register_ws_user_sender(42, "tok_a".to_string(), tx_a);
    let conn_b = state.register_ws_user_sender(42, "tok_b".to_string(), tx_b);
    assert_ne!(conn_a, conn_b);

    state.invalidate_user_session("tok_a");
    {
        let entry = state.ws_user_senders.get(&42).expect("tok_b が残るべきです");
        assert_eq!(entry.len(), 1);
        assert_eq!(entry[0].conn_id, conn_b);
        assert_eq!(entry[0].token, crate::auth::hash_session_token("tok_b"));
    }

    state.invalidate_user_session("tok_b");
    assert!(
        !state.ws_user_senders.contains_key(&42),
        "全トークン失効後はエントリ自体が削除されるべきです"
    );
}

#[tokio::test]
async fn invalidate_if_present_skips_missing_tokens_and_bumps_epoch_only_when_present() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let u_epoch0 = state.current_session_cache_epoch();
    assert!(!state.invalidate_user_session_if_present("unknown_tok"));
    assert_eq!(state.current_session_cache_epoch(), u_epoch0);

    // キャッシュに存在する場合のみ epoch が進む
    state.cache_user_session("cached_tok".to_string(), 1, Utc::now().timestamp() + 3600);
    assert!(state.invalidate_user_session_if_present("cached_tok"));
    assert_eq!(state.current_session_cache_epoch(), u_epoch0 + 1);

    // WS 送信チャネルのみに存在する場合も epoch が進む
    let (tx, _rx) = mpsc::channel(4);
    state.register_ws_user_sender(2, "ws_only_tok".to_string(), tx);
    assert!(state.invalidate_user_session_if_present("ws_only_tok"));
    assert_eq!(state.current_session_cache_epoch(), u_epoch0 + 2);

    // 管理者セッションも同様
    let a_epoch0 = state.current_admin_session_cache_epoch();
    assert!(!state.invalidate_admin_session_if_present("unknown_admin"));
    assert_eq!(state.current_admin_session_cache_epoch(), a_epoch0);

    state.cache_admin_session(
        "adm_tok".to_string(),
        "admin".to_string(),
        Utc::now().timestamp() + 3600,
    ).await;
    assert!(state.invalidate_admin_session_if_present("adm_tok"));
    assert_eq!(state.current_admin_session_cache_epoch(), a_epoch0 + 1);
}

#[tokio::test]
async fn invalidate_if_present_removes_both_cache_and_ws_sender_and_notifies() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    state.cache_user_session("both_tok".to_string(), 10, Utc::now().timestamp() + 3600);
    state.cache_user_session("other_tok".to_string(), 20, Utc::now().timestamp() + 3600);
    let (tx, _rx) = mpsc::channel(4);
    let handle_target = state.register_ws_user_sender_tracked(
        10,
        "both_tok".to_string(),
        i64::MAX,
        tx,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let (tx_other, _rx_other) = mpsc::channel(4);
    let handle_other = state.register_ws_user_sender_tracked(
        20,
        "other_tok".to_string(),
        i64::MAX,
        tx_other,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    let epoch_before = state.current_session_cache_epoch();
    let target_notified = handle_target.revoked_notify.notified();
    let other_notified = handle_other.revoked_notify.notified();
    tokio::pin!(target_notified);
    tokio::pin!(other_notified);
    target_notified.as_mut().enable();
    other_notified.as_mut().enable();

    assert!(state.invalidate_user_session_if_present("both_tok"));
    assert_eq!(state.current_session_cache_epoch(), epoch_before + 1);
    assert!(!state.session_cache.contains_key("both_tok"));
    assert!(!state.ws_user_senders.contains_key(&10));
    assert!(!state.ws_token_index.contains_key("both_tok"));
    assert!(handle_target.revoked.load(Ordering::Acquire));
    tokio::time::timeout(std::time::Duration::from_millis(100), target_notified)
        .await
        .expect("対象接続のセッション失効通知が発火するべきです");

    // 無関係な接続は起床せず、フラグも立たないこと（Thundering Herd 不発生）
    assert!(!handle_other.revoked.load(Ordering::Acquire));
    assert!(state.ws_token_index.contains_key(&crate::auth::hash_session_token("other_tok")));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), other_notified)
            .await
            .is_err(),
        "無関係な接続は失効通知で起床しないべきです"
    );
}

#[tokio::test]
async fn direct_sender_overflow_sets_flag_and_triggers_notify() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx, _rx) = mpsc::channel(1);
    let overflowed = Arc::new(AtomicBool::new(false));
    let overflow_notify = Arc::new(Notify::new());
    state.register_ws_user_sender_with_overflow(
        7,
        "tok_ov".to_string(),
        i64::MAX,
        tx,
        Arc::clone(&overflowed),
        Arc::clone(&overflow_notify),
    );

    let notified = overflow_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    // 1件目はキューに入るため溢れず配信成功カウントは 1
    assert_eq!(state.send_event_to_user(7, vec![1]), 1);
    assert!(!overflowed.load(Ordering::Acquire));

    // 2件目は満杯のためドロップされて配信成功カウントは 0 となり、溢れフラグと通知が発火する
    assert_eq!(state.send_event_to_user(7, vec![2]), 0);
    assert!(overflowed.load(Ordering::Acquire));
    tokio::time::timeout(std::time::Duration::from_millis(100), notified)
        .await
        .expect("溢れ通知が発火するべきです");
}

#[tokio::test]
async fn invalidate_expired_user_sessions_removes_ws_senders_and_notifies() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now().timestamp();
    state.cache_user_session("tok_exp".to_string(), 1, now - 10);
    state.cache_user_session("tok_ok".to_string(), 2, now + 3600);

    let (tx_exp, _rx_exp) = mpsc::channel(4);
    let (tx_ok, _rx_ok) = mpsc::channel(4);
    let handle_exp = state.register_ws_user_sender_tracked(
        1,
        "tok_exp".to_string(),
        i64::MAX,
        tx_exp,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let handle_ok = state.register_ws_user_sender_tracked(
        2,
        "tok_ok".to_string(),
        i64::MAX,
        tx_ok,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    let epoch_before = state.current_session_cache_epoch();
    let exp_notified = handle_exp.revoked_notify.notified();
    let ok_notified = handle_ok.revoked_notify.notified();
    tokio::pin!(exp_notified);
    tokio::pin!(ok_notified);
    exp_notified.as_mut().enable();
    ok_notified.as_mut().enable();

    let expired = state.cleanup_session_caches();
    let tok_exp_hash = crate::auth::hash_session_token("tok_exp");
    let tok_ok_hash = crate::auth::hash_session_token("tok_ok");
    assert_eq!(expired, vec![tok_exp_hash.clone()]);
    state.invalidate_expired_user_sessions(&expired);

    assert!(state.current_session_cache_epoch() > epoch_before);
    assert!(!state.ws_user_senders.contains_key(&1));
    assert!(state.ws_user_senders.contains_key(&2));
    assert!(!state.ws_token_index.contains_key(&tok_exp_hash));
    assert!(state.ws_token_index.contains_key(&tok_ok_hash));
    assert!(!state.session_cache.contains_key(&tok_exp_hash));
    assert!(state.session_cache.contains_key(&tok_ok_hash));
    assert!(handle_exp.revoked.load(Ordering::Acquire));
    tokio::time::timeout(std::time::Duration::from_millis(100), exp_notified)
        .await
        .expect("期限切れセッションの対象接続が起床するべきです");

    assert!(!handle_ok.revoked.load(Ordering::Acquire));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), ok_notified)
            .await
            .is_err(),
        "有効なセッションの接続は起床しないべきです"
    );
}

#[tokio::test]
async fn expired_ws_direct_sender_blocks_private_events_immediately() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let now = Utc::now().timestamp();
    let (tx_exp, mut rx_exp) = mpsc::channel(8);
    let (tx_ok, mut rx_ok) = mpsc::channel(8);
    state.register_ws_user_sender_with_overflow(
        1,
        "tok_exp".to_string(),
        now - 1,
        tx_exp,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    state.register_ws_user_sender_with_overflow(
        2,
        "tok_ok".to_string(),
        now + 3600,
        tx_ok,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    assert_eq!(state.send_event_to_user(1, vec![1, 2]), 0);
    assert!(rx_exp.try_recv().is_err(), "期限切れ接続へは私的イベントを送らないべきです");

    assert_eq!(state.send_event_to_user(2, vec![3, 4]), 1);
    assert_eq!(rx_ok.try_recv().unwrap(), Bytes::from_static(&[3, 4]));

    assert_eq!(state.send_event_to_users(&[1, 2], vec![5, 6]), 1);
    assert!(rx_exp.try_recv().is_err());
    assert_eq!(rx_ok.try_recv().unwrap(), Bytes::from_static(&[5, 6]));
}

#[tokio::test]
async fn check_season_rollover_resets_entities_and_sessions_like_regenerate_map() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let current_target = crate::season::compute_cycle_id(Utc::now(), SeasonSchedule { origin: 2020 * 12, ..Default::default() });
    let old_season = current_target.saturating_sub(1);
    let state = AppState::new(test_config(), pool, board, params, old_season);
    state.game_rules.write().season_origin_month = 202001;

    let now_dt = Utc::now();
    let now_rfc3339 = now_dt.to_rfc3339();
    let expires_rfc3339 = (now_dt + chrono::Duration::hours(1)).to_rfc3339();
    let expires_unix = now_dt.timestamp() + 3600;

    // ユーザー・ユーザーセッション・管理者セッションを投入
    for (uid, name) in [(1_i64, "u1"), (2_i64, "u2"), (3_i64, "u3")] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'hash', 50, ?, ?)",
        )
        .bind(uid)
        .bind(name)
        .bind(if uid <= 2 { uid } else { 0 })
        .bind(&now_rfc3339)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES ('tok_u1', 1, ?, unixepoch(?))",
    )
    .bind(&now_rfc3339)
    .bind(&expires_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session("tok_u1".to_string(), 1, expires_unix);
    let (ws_tx, _ws_rx) = mpsc::channel(8);
    state.register_ws_user_sender(1, "tok_u1".to_string(), ws_tx);

    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES ('adm_tok', 'admin', ?, unixepoch(?))",
    )
    .bind(&now_rfc3339)
    .bind(&expires_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();

    // 勢力・メンバー・参加申請・外交を投入
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, ?, '勢力A', 0, 1, ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (2, ?, '勢力B', 1, 2, ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    for (fid, uid) in [(1_i64, 1_i64), (2_i64, 2_i64)] {
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (?, ?, ?)",
        )
        .bind(fid)
        .bind(uid)
        .bind(&now_rfc3339)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (1, 3, ?)",
    )
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, started_at) VALUES (?, 1, 2, ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at) VALUES (?, 1, 2, 1, ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (?, 1, 2, 5, ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();

    // 旧シーズンの行動ログ・タイムラプスを投入
    crate::db::insert_player_log_logged(
        &state.pool,
        crate::db::PlayerLogInput::new(old_season, 1, "u1", 1, "territory", "旧シーズンのログ"),
    )
    .await;
    sqlx::query(
        "INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, created_at) VALUES (?, 1, 100, 100, X'1f8b', ?)",
    )
    .bind(old_season)
    .bind(&now_rfc3339)
    .execute(&state.pool)
    .await
    .unwrap();

    let gen_before = state.map_generation.load(Ordering::Acquire);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    let rolled = state.check_season_rollover().await.unwrap();
    assert!(rolled, "シーズンロールオーバーが実行されるべきです");
    assert_eq!(state.current_season_id(), current_target);
    assert!(
        state.map_generation.load(Ordering::Acquire) > gen_before,
        "ロールオーバー後は map_generation が進むべきです"
    );

    // ユーザー・セッション・勢力・外交の8テーブルがすべて空であること
    for table in [
        "users",
        "sessions",
        "factions",
        "faction_members",
        "faction_join_requests",
        "diplomacy_wars",
        "ceasefire_proposals",
        "diplomacy_truces",
    ] {
        let sql = format!("SELECT COUNT(*) FROM {}", table);
        let cnt: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(cnt, 0, "{} テーブルは空にリセットされるべきです", table);
    }

    // 管理者セッションは維持されること
    let admin_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_sessions")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(admin_cnt, 1, "admin_sessions は保持されるべきです");

    // メモリ上のユーザーセッションキャッシュと WS 送信チャネルが即時無効化されていること
    assert!(
        state.resolve_active_user_session("tok_u1").await.is_none(),
        "ユーザーセッションキャッシュとDBが即時無効化されるべきです"
    );
    assert!(
        state.ws_user_senders.is_empty(),
        "ws_user_senders がクリアされるべきです"
    );
    assert!(
        state.ws_token_index.is_empty(),
        "ws_token_index がクリアされるべきです"
    );

    // 旧シーズンの行動ログ・タイムラプスが保持されていること
    let old_logs: Vec<String> =
        sqlx::query_scalar("SELECT summary FROM player_logs WHERE season_id = ?")
            .bind(old_season)
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(old_logs, vec!["旧シーズンのログ".to_string()]);
    let old_tl_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames WHERE season_id = ?")
            .bind(old_season)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(old_tl_cnt, 1, "旧シーズンのタイムラプスは保持されるべきです");

    // 新シーズンの開始システムログが記録されていること
    let new_logs: Vec<String> =
        sqlx::query_scalar("SELECT summary FROM player_logs WHERE season_id = ?")
            .bind(current_target)
            .fetch_all(&state.pool)
            .await
            .unwrap();
    assert_eq!(new_logs.len(), 1);
    assert!(new_logs[0].contains(&format!("シーズン#{} 開始", current_target)));

    // season_reset イベントがブロードキャストされていること
    let mut found_event = false;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "season_reset" && ev["season_id"] == current_target {
                found_event = true;
            }
        }
    }
    assert!(found_event, "season_reset イベントがブロードキャストされるべきです");
}

#[tokio::test]
async fn invalidate_user_sessions_by_uid_notifies_only_target_user_and_cleans_token_index() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx1, _rx1) = mpsc::channel(4);
    let (tx2, _rx2) = mpsc::channel(4);
    let (tx3, _rx3) = mpsc::channel(4);
    let h_u1_a = state.register_ws_user_sender_tracked(
        1,
        "tok_u1_a".to_string(),
        i64::MAX,
        tx1,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let h_u1_b = state.register_ws_user_sender_tracked(
        1,
        "tok_u1_b".to_string(),
        i64::MAX,
        tx2,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let h_u2 = state.register_ws_user_sender_tracked(
        2,
        "tok_u2".to_string(),
        i64::MAX,
        tx3,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    let n1a = h_u1_a.revoked_notify.notified();
    let n1b = h_u1_b.revoked_notify.notified();
    let n2 = h_u2.revoked_notify.notified();
    tokio::pin!(n1a);
    tokio::pin!(n1b);
    tokio::pin!(n2);
    n1a.as_mut().enable();
    n1b.as_mut().enable();
    n2.as_mut().enable();

    state.invalidate_user_sessions_by_uid(1);

    assert!(!state.ws_user_senders.contains_key(&1));
    assert!(!state.ws_token_index.contains_key("tok_u1_a"));
    assert!(!state.ws_token_index.contains_key("tok_u1_b"));
    assert!(h_u1_a.revoked.load(Ordering::Acquire));
    assert!(h_u1_b.revoked.load(Ordering::Acquire));
    tokio::time::timeout(std::time::Duration::from_millis(100), n1a)
        .await
        .expect("uid=1 の接続Aが起床するべきです");
    tokio::time::timeout(std::time::Duration::from_millis(100), n1b)
        .await
        .expect("uid=1 の接続Bが起床するべきです");

    assert!(state.ws_user_senders.contains_key(&2));
    assert!(state.ws_token_index.contains_key(&crate::auth::hash_session_token("tok_u2")));
    assert!(!h_u2.revoked.load(Ordering::Acquire));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), n2)
            .await
            .is_err(),
        "別ユーザー uid=2 の接続は起床しないべきです"
    );
}

#[tokio::test]
async fn invalidate_all_user_sessions_notifies_all_registered_connections_and_cleans_token_index() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let (tx1, _rx1) = mpsc::channel(4);
    let (tx2, _rx2) = mpsc::channel(4);
    let h1 = state.register_ws_user_sender_tracked(
        1,
        "tok_1".to_string(),
        i64::MAX,
        tx1,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let h2 = state.register_ws_user_sender_tracked(
        2,
        "tok_2".to_string(),
        i64::MAX,
        tx2,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    let n1 = h1.revoked_notify.notified();
    let n2 = h2.revoked_notify.notified();
    tokio::pin!(n1);
    tokio::pin!(n2);
    n1.as_mut().enable();
    n2.as_mut().enable();

    state.invalidate_all_user_sessions();

    assert!(state.ws_user_senders.is_empty());
    assert!(state.ws_token_index.is_empty());
    assert!(h1.revoked.load(Ordering::Acquire));
    assert!(h2.revoked.load(Ordering::Acquire));
    tokio::time::timeout(std::time::Duration::from_millis(100), n1)
        .await
        .expect("uid=1 が起床するべきです");
    tokio::time::timeout(std::time::Duration::from_millis(100), n2)
        .await
        .expect("uid=2 が起床するべきです");
}

#[tokio::test]
async fn unregister_ws_user_sender_cleans_token_index_without_affecting_sibling_tabs() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    // 同一トークンで2タブ接続している場合、片方だけ解除してももう片方は逆引き対象に残ること
    let (tx_tab1, _rx_tab1) = mpsc::channel(4);
    let (tx_tab2, _rx_tab2) = mpsc::channel(4);
    let h_tab1 = state.register_ws_user_sender_tracked(
        7,
        "shared_tok".to_string(),
        i64::MAX,
        tx_tab1,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );
    let h_tab2 = state.register_ws_user_sender_tracked(
        7,
        "shared_tok".to_string(),
        i64::MAX,
        tx_tab2,
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
    );

    state.unregister_ws_user_sender(7, h_tab1.conn_id);

    assert!(!h_tab1.revoked.load(Ordering::Acquire));
    let shared_hash = crate::auth::hash_session_token("shared_tok");
    {
        let targets = state
            .ws_token_index
            .get(&shared_hash)
            .expect("残りタブが逆引きインデックスに保持されるべきです");
        assert_eq!(targets.as_slice(), &[(7, h_tab2.conn_id)]);
    }

    // トークン失効時に残りタブのみ起床・掃除されること
    let n2 = h_tab2.revoked_notify.notified();
    tokio::pin!(n2);
    n2.as_mut().enable();
    state.invalidate_user_session("shared_tok");

    assert!(h_tab2.revoked.load(Ordering::Acquire));
    assert!(!state.ws_user_senders.contains_key(&7));
    assert!(!state.ws_token_index.contains_key(&shared_hash));
    tokio::time::timeout(std::time::Duration::from_millis(100), n2)
        .await
        .expect("残りタブが失効通知で起床するべきです");

    // ws_user_senders 登録→ws_token_index 登録の間に失効した場合でも fallback_token 指定で逆引きを掃除できること
    let raced_hash = crate::auth::hash_session_token("raced_tok");
    state.ws_token_index.insert(raced_hash.clone(), vec![(8, 999)]);
    state.unregister_ws_user_sender_with_token(8, 999, Some("raced_tok"));
    assert!(!state.ws_token_index.contains_key(&raced_hash));
}

#[tokio::test]
async fn clear_all_season_cooldowns_clears_pending_last_disconnected() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    state
        .pending_last_disconnected
        .insert(42, (1, 0, 1_700_000_000));
    assert_eq!(state.pending_last_disconnected.len(), 1);
    state.empty_cession_seasons.insert(1, 1);
    state.preview_last_paint.insert(1, 42);
    state.clear_all_season_cooldowns();
    assert!(state.empty_cession_seasons.is_empty());
    assert!(state.preview_last_paint.is_empty());
    assert!(state.pending_last_disconnected.is_empty());
}

#[tokio::test]
async fn clear_all_season_cooldowns_clears_id_keyed_rate_limiters_without_touching_ip_limiters() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    assert!(state.account_limiter.check_and_consume("1"));
    assert!(state.action_account_limiter.check_and_consume("1"));
    assert!(state.cession_send_limiter.check_and_consume("1"));
    assert!(state.cession_eval_limiter.check_and_consume("1"));
    assert!(state.alliance_mutation_limiter.check_and_consume("1"));
    assert!(state.secede_attempt_limiter.check_and_consume("1"));
    assert!(state.ip_limiter.check_and_consume("198.51.100.10"));

    // recolor_limiter はバースト枠を消費して非 Allowed にしておく
    let mut recolor_limited = false;
    for _ in 0..64 {
        if state
            .recolor_limiter
            .check_and_consume("1", 1, std::time::Duration::from_secs(60))
            != crate::auth::AdaptiveRateLimitResult::Allowed
        {
            recolor_limited = true;
            break;
        }
    }
    assert!(recolor_limited, "事前準備で recolor_limiter が制限状態になるべき");

    state.clear_all_season_cooldowns();

    assert_eq!(state.account_limiter.entry_count_for_test(), 0);
    assert_eq!(state.action_account_limiter.entry_count_for_test(), 0);
    assert_eq!(state.cession_send_limiter.entry_count_for_test(), 0);
    assert_eq!(state.cession_eval_limiter.entry_count_for_test(), 0);
    assert_eq!(state.alliance_mutation_limiter.entry_count_for_test(), 0);
    assert_eq!(state.secede_attempt_limiter.entry_count_for_test(), 0);
    assert_eq!(
        state
            .recolor_limiter
            .check_and_consume("1", 1, std::time::Duration::from_secs(60)),
        crate::auth::AdaptiveRateLimitResult::Allowed,
        "clear_all_season_cooldowns 後に recolor_limiter が初期化されているべき"
    );
    assert_eq!(
        state.ip_limiter.entry_count_for_test(),
        1,
        "IPキーのリミッタは clear_all_season_cooldowns で消去されてはならない"
    );
}

#[tokio::test]
async fn replace_user_session_cache_still_evicts_and_revokes_when_epoch_advances() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let future_exp = Utc::now().timestamp() + 3600;
    let epoch0 = state.current_session_cache_epoch();
    state.cache_user_session_if_epoch("evict_tok".to_string(), 7, future_exp, epoch0);

    let (tx, _rx) = mpsc::channel(4);
    let conn_id = state.register_ws_user_sender(7, "evict_tok".to_string(), tx);

    // 別ユーザーのログアウト等でグローバル epoch が進んだ状態を再現
    let expected_epoch = state.current_session_cache_epoch();
    state.invalidate_user_session("other_user_tok");
    assert_ne!(state.current_session_cache_epoch(), expected_epoch);

    state.replace_user_session_cache(
        &["evict_tok".to_string()],
        "new_tok".to_string(),
        7,
        future_exp,
        expected_epoch,
    );

    assert!(
        !state.session_cache.contains_key("evict_tok"),
        "epoch 不一致時でも追い出し対象トークンはキャッシュから削除されるべきです"
    );
    assert!(
        !state.session_cache.contains_key("new_tok"),
        "epoch 不一致時は新トークンのみキャッシュ登録を見送るべきです"
    );
    let remaining_ws = state
        .ws_user_senders
        .get(&7)
        .map(|list| list.iter().any(|s| s.conn_id == conn_id))
        .unwrap_or(false);
    assert!(
        !remaining_ws,
        "epoch 不一致時でも追い出し対象トークンの WS 接続は切断されるべきです"
    );
}

#[tokio::test]
async fn replace_admin_session_cache_evicts_and_skips_insert_when_epoch_advances() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    let future_exp = Utc::now().timestamp() + 3600;
    let epoch0 = state.current_admin_session_cache_epoch();
    state.cache_admin_session_if_epoch(
        "evict_admin_tok".to_string(),
        "admin".to_string(),
        future_exp,
        epoch0,
    );

    let expected_epoch = state.current_admin_session_cache_epoch();
    state.invalidate_admin_session("concurrent_evicted_tok");
    assert_ne!(state.current_admin_session_cache_epoch(), expected_epoch);

    state.replace_admin_session_cache(
        &["evict_admin_tok".to_string()],
        "stale_new_admin_tok".to_string(),
        "admin".to_string(),
        future_exp,
        expected_epoch,
    );

    assert!(
        !state.admin_session_cache.contains_key("evict_admin_tok"),
        "epoch 不一致時でも追い出し対象管理者トークンはキャッシュから削除されるべきです"
    );
    assert!(
        !state.admin_session_cache.contains_key("stale_new_admin_tok"),
        "epoch 不一致時は新管理者トークンのキャッシュ登録を見送るべきです"
    );
}

#[tokio::test]
async fn flush_pending_client_meta_batches_150_users_without_ch_suffix() {
    let state = AppState::new(
        test_config(),
        init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &vec![1; 2500]),
        MapGenParams::default_with_seed(1),
        1,
    );
    sqlx::query(
        "WITH RECURSIVE ids(id) AS (SELECT 1 UNION ALL SELECT id + 1 FROM ids WHERE id < 150)
         INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
         SELECT id, 'u' || id, 'h', 30, 0, ? FROM ids",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&state.pool)
    .await
    .unwrap();

    let season = state.current_season_id();
    let generation = state.map_generation.load(Ordering::Acquire);
    for uid in 1..=150 {
        state.record_user_client_meta(
            uid,
            season,
            generation,
            format!("203.0.113.{uid}"),
            Some(format!("Browser/{uid}")),
        );
    }

    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 150);
    let updated: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users
         WHERE last_ip = '203.0.113.' || id AND last_user_agent = 'Browser/' || id",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(updated, 150);
    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 0);
}

#[tokio::test]
async fn record_and_flush_pending_client_meta_updates_db_preserves_ua_and_drops_stale() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let cur_sid = state.current_season_id();
    let cur_mgen = state.map_generation.load(Ordering::Acquire);
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_ip, last_user_agent, created_at) VALUES (1, 'u1', 'h', 30, 0, '192.0.2.1', 'InitUA/1.0', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_ip, last_user_agent, created_at) VALUES (2, 'u2', 'h', 30, 0, '192.0.2.2', 'ExistingUA/2.0', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_ip, last_user_agent, created_at) VALUES (3, 'u3', 'h', 30, 0, '192.0.2.3', 'KeepUA/3.0', ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // u1: Some(UA) の後に None UA で上書き記録しても直前の Some(UA) が維持される
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "203.0.113.10".to_string(),
        Some("NewBrowser/1.0".to_string()),
    );
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "203.0.113.11".to_string(),
        None,
    );
    // u2: None UA のみ記録した場合、DB の既存 UA を維持しつつ IP のみ更新される
    state.record_user_client_meta(2, cur_sid, cur_mgen, "198.51.100.22".to_string(), None);
    // u3: 古いマップ世代のエントリはフラッシュ対象外として破棄される
    state.record_user_client_meta(
        3,
        cur_sid,
        cur_mgen.wrapping_add(1),
        "198.51.100.99".to_string(),
        Some("StaleUA/9.0".to_string()),
    );

    let flushed = state.flush_pending_client_meta().await.unwrap();
    assert_eq!(flushed, 2);
    assert!(state.pending_client_meta.is_empty());

    let (u1_ip, u1_ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u1_ip.as_deref(), Some("203.0.113.11"));
    assert_eq!(u1_ua.as_deref(), Some("NewBrowser/1.0"));

    let (u2_ip, u2_ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 2")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u2_ip.as_deref(), Some("198.51.100.22"));
    assert_eq!(u2_ua.as_deref(), Some("ExistingUA/2.0"));

    let (u3_ip, u3_ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 3")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u3_ip.as_deref(), Some("192.0.2.3"));
    assert_eq!(u3_ua.as_deref(), Some("KeepUA/3.0"));

    // 127.0.0.1 は未記録扱い: UA も None なら未フラッシュ登録されない
    state.record_user_client_meta(1, cur_sid, cur_mgen, "127.0.0.1".to_string(), None);
    assert!(state.pending_client_meta.is_empty());

    // 127.0.0.1 + Some(UA) は既存 last_ip を維持しつつ UA のみ更新する
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "127.0.0.1".to_string(),
        Some("LocalBrowser/1.0".to_string()),
    );
    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 1);
    let (u1_ip_after, u1_ua_after): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(u1_ip_after.as_deref(), Some("203.0.113.11"));
    assert_eq!(u1_ua_after.as_deref(), Some("LocalBrowser/1.0"));
}

#[tokio::test]
async fn flush_pending_client_meta_serializes_concurrent_flushes_without_stale_overwrite() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'meta_race', 'h', 100, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let cur_sid = state.current_season_id();
    let cur_mgen = state.map_generation.load(Ordering::Acquire);
    // 1回目の古い値を積んだ状態でフラッシュロックを模擬取得し、2回目のフラッシュが待機することを確認
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.1".to_string(),
        Some("OldUA/1.0".to_string()),
    );
    let held_guard = state.client_meta_flush_lock.write().await;
    let state_bg = Arc::clone(&state);
    let waiter = tokio::spawn(async move { state_bg.flush_pending_client_meta().await });
    tokio::task::yield_now().await;
    assert!(!waiter.is_finished(), "並列フラッシュは排他ロック解放まで待機すべき");

    // 先行処理が新しい値へ更新してロック解放後、後続フラッシュが最新値のみを永続化すること
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.2".to_string(),
        Some("NewUA/2.0".to_string()),
    );
    drop(held_guard);

    let flushed = waiter.await.unwrap().unwrap();
    assert_eq!(flushed, 1);
    let (ip, ua): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ip.as_deref(), Some("198.51.100.2"));
    assert_eq!(ua.as_deref(), Some("NewUA/2.0"));
    assert!(state.pending_client_meta.is_empty());
}

#[tokio::test]
async fn flush_pending_client_meta_preserves_android_ch_suffix_on_same_base_ua() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let now = chrono::Utc::now().to_rfc3339();
    let base_ua = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 Chrome/131.0.0.0 Mobile Safari/537.36";
    let ch_ua = format!("{base_ua} [CH: Android 14; Pixel 8]");
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, last_ip, last_user_agent, created_at) VALUES (1, 'u1', 'h', 30, 0, '192.0.2.1', ?, ?)",
    )
    .bind(&ch_ua)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let cur_sid = state.current_season_id();
    let cur_mgen = state.map_generation.load(Ordering::Acquire);

    // 1. 同一ベース UA の CH なし更新（WS 接続相当）では既存の [CH: ...] が保持される
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.10".to_string(),
        Some(base_ua.to_string()),
    );
    state.flush_pending_client_meta().await.unwrap();
    let (ip1, ua1): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ip1.as_deref(), Some("198.51.100.10"));
    assert_eq!(ua1.as_deref(), Some(ch_ua.as_str()));

    // 2. 新しい CH 付き UA では正常に更新される
    let ch_ua_v2 = format!("{base_ua} [CH: Android 15; Pixel 9]");
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.11".to_string(),
        Some(ch_ua_v2.clone()),
    );
    state.flush_pending_client_meta().await.unwrap();
    let (_, ua2): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ua2.as_deref(), Some(ch_ua_v2.as_str()));

    // 3. 別端末・別ブラウザ（ベース UA が異なる）からの接続では上書きされる
    let other_ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0.0.0";
    state.record_user_client_meta(
        1,
        cur_sid,
        cur_mgen,
        "198.51.100.12".to_string(),
        Some(other_ua.to_string()),
    );
    state.flush_pending_client_meta().await.unwrap();
    let (_, ua3): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT last_ip, last_user_agent FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(ua3.as_deref(), Some(other_ua));
}

#[tokio::test]
async fn admin_sessions_rejected_when_disabled_or_id_mismatched_and_invalidated_on_credential_change()
{
    let pool = init_memory_db().await.unwrap();
    let now_str = Utc::now().to_rfc3339();
    let future_exp = (Utc::now() + chrono::Duration::hours(6)).timestamp();

    // 1. 管理者認証が有効な初期起動でフィンガープリントを記録し、セッションを追加
    let mut cfg1 = test_config();
    cfg1.dev_mode = false;
    cfg1.admin_id = "admin1".to_string();
    cfg1.set_admin_password_for_test(Some("StrongPass-12345!".to_string()));
    crate::runtime::startup::reconcile_admin_sessions_on_startup(&pool, &cfg1)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES ('adm_tok_1', 'admin1', ?, ?)",
    )
    .bind(&now_str)
    .bind(future_exp)
    .execute(&pool)
    .await
    .unwrap();

    // 同一認証情報での再起動ではセッションが維持される
    crate::runtime::startup::reconcile_admin_sessions_on_startup(&pool, &cfg1)
        .await
        .unwrap();
    let cnt_same: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cnt_same, 1);

    // 2. パスワード変更での再起動で既存セッションが全失効する
    let mut cfg2 = cfg1.clone();
    cfg2.set_admin_password_for_test(Some("RotatedPass-67890!".to_string()));
    crate::runtime::startup::reconcile_admin_sessions_on_startup(&pool, &cfg2)
        .await
        .unwrap();
    let cnt_rotated: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cnt_rotated, 0);

    // 3. 管理者ログイン無効化（admin_password=None）時は resolve_active_admin_session が拒否し、起動時も削除される
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix) VALUES (?, 'admin1', ?, ?), (?, 'other_admin', ?, ?)",
    )
    .bind(crate::auth::hash_session_token("adm_tok_2"))
    .bind(&now_str)
    .bind(future_exp)
    .bind(crate::auth::hash_session_token("adm_tok_other"))
    .bind(&now_str)
    .bind(future_exp)
    .execute(&pool)
    .await
    .unwrap();

    let mut cfg_disabled = cfg2.clone();
    cfg_disabled.set_admin_password_for_test(None);
    let board = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state_disabled = AppState::new(
        cfg_disabled.clone(),
        pool.clone(),
        board,
        MapGenParams::default_with_seed(1),
        1,
    );
    assert_eq!(state_disabled.resolve_active_admin_session("adm_tok_2").await.unwrap(), None);

    // 4. admin_id 不一致セッションは resolve_active_admin_session で拒否・削除される
    let board2 = Board::from_terrain(50, 50, &vec![1u8; 50 * 50]);
    let state_enabled = AppState::new(
        cfg2.clone(),
        pool.clone(),
        board2,
        MapGenParams::default_with_seed(1),
        1,
    );
    assert_eq!(
        state_enabled.resolve_active_admin_session("adm_tok_other").await.unwrap(),
        None
    );
    assert_eq!(
        state_enabled.resolve_active_admin_session("adm_tok_2").await.unwrap(),
        Some("admin1".to_string())
    );

    // 5. 無効化状態での再起動で残りセッションも全削除される
    crate::runtime::startup::reconcile_admin_sessions_on_startup(&pool, &cfg_disabled)
        .await
        .unwrap();
    let cnt_after_disable: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM admin_sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cnt_after_disable, 0);
}

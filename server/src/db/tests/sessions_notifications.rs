use super::super::schema::create_schema;
use super::super::*;
use chrono::Utc;

#[tokio::test]
async fn enforce_user_session_limit_and_cleanup_old_data_work() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    let valid_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_lim', 'h', 30, 0, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();

    for i in 1..=5 {
        sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES (?, 1, unixepoch(?), ?)")
            .bind(format!("tok_{}", i))
            .bind(&valid_exp)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut evicted = enforce_user_session_limit(&pool, 1, 3).await;
    evicted.sort();
    assert_eq!(evicted, vec!["tok_1".to_string(), "tok_2".to_string()]);
    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT token FROM sessions ORDER BY rowid ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        remaining,
        vec!["tok_3".to_string(), "tok_4".to_string(), "tok_5".to_string()]
    );

    // 旧シーズンデータ削除テスト
    sqlx::query("INSERT INTO faction_history (season_id, faction_id, color_id, name) VALUES (1, 10, 1, 'test'), (10, 20, 1, 'test')")
        .execute(&pool)
        .await
        .unwrap();
    cleanup_old_data(&pool, 10).await;
    let seasons_left: Vec<i64> =
        sqlx::query_scalar("SELECT season_id FROM faction_history ORDER BY season_id ASC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(seasons_left, vec![10]);
}

#[tokio::test]
async fn cleanup_expired_sessions_returns_only_expired_user_tokens() {
    let pool = init_memory_db().await.unwrap();
    let now_dt = Utc::now();
    let now_str = now_dt.to_rfc3339();
    let expired_str = (now_dt - chrono::Duration::seconds(120)).to_rfc3339();
    let valid_str = (now_dt + chrono::Duration::hours(2)).to_rfc3339();

    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_ret', 'h', 30, 0, ?)")
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("INSERT INTO sessions (token, user_id, expires_at_unix, created_at) VALUES ('u_exp_1', 1, unixepoch(?), ?), ('u_valid_1', 1, unixepoch(?), ?)")
        .bind(&expired_str)
        .bind(&now_str)
        .bind(&valid_str)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, expires_at_unix, created_at) VALUES ('adm_exp_1', 'admin', unixepoch(?), ?)")
        .bind(&expired_str)
        .bind(&now_str)
        .execute(&pool)
        .await
        .unwrap();

    let mut removed_user_tokens = cleanup_expired_sessions(&pool).await;
    removed_user_tokens.sort();
    assert_eq!(removed_user_tokens, vec!["u_exp_1".to_string()]);
}

#[tokio::test]
async fn cleanup_uses_effective_user_expiry_and_keeps_push_subscriptions() {
    let pool = init_memory_db().await.unwrap();
    let issued = "2026-01-01T00:00:00.999999999Z";
    let now = chrono::DateTime::parse_from_rfc3339(issued).unwrap().timestamp() + 7 * 86400;
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'expiry', 'h', ?)")
        .bind(issued).execute(&pool).await.unwrap();
    let recent = "2026-01-07T23:00:00Z";
    for (token, created, stored) in [
        ("extended", issued, now + 86400),
        ("short", recent, now),
        ("valid", recent, now + 1),
        ("next", "2026-01-01T09:00:01+09:00", now + 86400),
    ] {
        sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
            .bind(token).bind(created).bind(stored).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix)
                 VALUES ('admin', 'admin', ?, ?)")
        .bind(recent).bind(now + 11 * 3600).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO push_subscriptions
                 (user_id, endpoint, p256dh, auth, created_at, updated_at, session_token)
                 VALUES (1, 'https://example.com/push', 'key', 'auth', ?1, ?1, 'extended')")
        .bind(issued).execute(&pool).await.unwrap();

    sqlx::query("PRAGMA user_version = 6").execute(&pool).await.unwrap();
    create_schema(&pool).await.unwrap();
    assert!(sessions::cleanup_expired_sessions_at(&pool, now - 1).await.is_empty());
    let mut removed = sessions::cleanup_expired_sessions_at(&pool, now).await;
    removed.sort();
    assert_eq!(removed, ["extended", "short"]);
    let remaining: Vec<String> = sqlx::query_scalar("SELECT token FROM sessions ORDER BY token")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(remaining, ["next", "valid"]);
    let owner: Option<String> = sqlx::query_scalar("SELECT session_token FROM push_subscriptions")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(owner, None);
    let admin_exp: i64 = sqlx::query_scalar("SELECT expires_at_unix FROM admin_sessions")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(admin_exp, now + 11 * 3600);
}

#[tokio::test]
async fn cleanup_deletes_more_than_one_batch_at_the_expiry_second() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().timestamp();
    let cutoff = now - crate::auth::USER_SESSION_TTL_SECS;
    let next = chrono::DateTime::from_timestamp(cutoff + 1, 0).unwrap().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'batch', 'h', ?)")
        .bind(&next).execute(&pool).await.unwrap();
    // 501件が同じ秒に失効し、最後の1件は次のバッチに回る。
    sqlx::query(
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM ids WHERE i < 501)
         INSERT INTO sessions (token, user_id, created_at, expires_at_unix)
         SELECT 'valid-' || i, 1, ?, ? FROM ids",
    )
    .bind(&next).bind(now + 1).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES ('last', 1, ?, ?)")
        .bind(&next).bind(now).execute(&pool).await.unwrap();
    assert_eq!(sessions::cleanup_expired_sessions_at(&pool, now).await, ["last"]);
    assert_eq!(sessions::cleanup_expired_sessions_at(&pool, now + 1).await.len(), 501);
}

#[tokio::test]
async fn unused_session_expires_indexes_are_dropped_and_admin_limit_works() {
    let pool = init_memory_db().await.unwrap();
    for idx_name in ["idx_sessions_expires_at", "idx_admin_sessions_expires_at"] {
        let found: Option<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND name = ?",
        )
        .bind(idx_name)
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert!(found.is_none(), "{} は削除されているべきです", idx_name);
    }

    let now = now_rfc3339();
    let valid_exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    for i in 1..=4 {
        sqlx::query("INSERT INTO admin_sessions (token, admin_id, expires_at_unix, created_at) VALUES (?, 'admin', unixepoch(?), ?)")
            .bind(format!("adm_{}", i))
            .bind(&valid_exp)
            .bind(&now)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut evicted = enforce_admin_session_limit(&pool, "admin", 2).await;
    evicted.sort();
    assert_eq!(evicted, vec!["adm_1".to_string(), "adm_2".to_string()]);
}

#[tokio::test]
async fn alliance_request_history_uses_diplomacy_limit() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, faction_id, created_at) VALUES (1, 'member', 'h', 7, ?)")
        .bind(now_rfc3339()).execute(&pool).await.unwrap();
    let notices: Vec<_> = [
        "同盟加盟申請", "同盟加盟申請の取り下げ", "同盟加盟申請の結果",
        "勢力通知1", "勢力通知2", "勢力通知3",
    ].into_iter().map(|title| NewUserNotification {
        user_id: 1,
        kind: "faction".into(),
        title: title.into(),
        message: title.into(),
        action_kind: None,
        action_target_id: title.starts_with("同盟加盟申請").then_some(7),
        highlight_cells: None,
        is_read: false,
    }).collect();
    insert_user_notifications(&pool, 1, &notices).await.unwrap();
    let (items, unread) = list_user_notifications(&pool, 1, 1, 3).await.unwrap();
    assert_eq!(items.len(), 6);
    assert_eq!(unread, 6);

    // 外交枠に移っても、所属を離れた後は申請履歴を返さない。
    sqlx::query("UPDATE users SET faction_id=0 WHERE id=1").execute(&pool).await.unwrap();
    let (items, unread) = list_user_notifications(&pool, 1, 1, 3).await.unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(unread, 3);
}

#[tokio::test]
async fn user_notifications_crud_cleanup_and_season_reset_work() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 0, ?), (2, 'u2', 'h', 30, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 1) 挿入時の重複排除と未読取得
    let inserted = insert_user_notifications(
        &pool,
        5,
        &[
            NewUserNotification {
                user_id: 1,
                kind: "join_request".into(),
                title: "参加申請".into(),
                message: "u2 から参加申請が届きました".into(),
                action_kind: Some("join_request".into()),
                action_target_id: Some(2),
                highlight_cells: None,
                is_read: false,
            },
            // 同一バッチ内重複は無視されること
            NewUserNotification {
                user_id: 1,
                kind: "join_request".into(),
                title: "参加申請".into(),
                message: "u2 から参加申請が届きました".into(),
                action_kind: Some("join_request".into()),
                action_target_id: Some(2),
                highlight_cells: None,
                is_read: false,
            },
            NewUserNotification {
                user_id: 1,
                kind: "war".into(),
                title: "開戦！".into(),
                message: "「A」が「B」へ宣戦布告しました".into(),
                action_kind: None,
                action_target_id: None,
                highlight_cells: None,
                is_read: true,
            },
            // 存在しないユーザーは無視されること
            NewUserNotification {
                user_id: 999,
                kind: "info".into(),
                title: "skip".into(),
                message: "skip".into(),
                action_kind: None,
                action_target_id: None,
                highlight_cells: None,
                is_read: false,
            },
        ],
    )
    .await
    .unwrap();
    assert_eq!(inserted, 2);

    let (items, unread) = list_user_notifications(&pool, 5, 1, 60).await.unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(unread, 1);
    assert_eq!(items[0].title, "開戦！");
    assert!(items[0].read);
    assert_eq!(items[1].title, "参加申請");
    assert!(!items[1].read);

    // 2) 要対応通知の既読化
    let mut tx = pool.begin().await.unwrap();
    let action_updated = mark_action_notifications_read_in_tx(&mut tx, 5, "join_request", 2, None)
        .await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(action_updated, 1);
    let (_, unread_after_action) = list_user_notifications(&pool, 5, 1, 60).await.unwrap();
    assert_eq!(unread_after_action, 0);

    // 3) カテゴリ別50件超の通知に対する cleanup_old_data トリム（各カテゴリ最新30件残し）と旧シーズン削除
    let old_inserted = insert_user_notifications(
        &pool,
        1,
        &[NewUserNotification {
            user_id: 2,
            kind: "war".into(),
            title: "旧通知".into(),
            message: "old".into(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        }],
    )
    .await
    .unwrap();
    assert_eq!(old_inserted, 1);

    // 同盟通知は元の種別の勢力・戦争通知が増えても外交枠に残る。
    let mut bulk: Vec<NewUserNotification> = Vec::new();
    for (kind, title) in [("faction", "同盟招待"), ("war", "参戦要請")] {
        bulk.push(NewUserNotification {
            user_id: 2,
            kind: kind.into(),
            title: title.into(),
            message: title.into(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        });
    }
    for i in 1..=5 {
        bulk.push(NewUserNotification {
            user_id: 2,
            kind: if i % 2 == 0 { "cession" } else { "ceasefire" }.into(),
            title: format!("外交#{}", i),
            message: format!("dip#{}", i),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        });
    }
    for i in 1..=55 {
        bulk.push(NewUserNotification {
            user_id: 2,
            kind: "faction".into(),
            title: format!("通知#{}", i),
            message: format!("msg#{}", i),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        });
    }
    for i in 1..=65 {
        bulk.push(NewUserNotification {
            user_id: 2,
            kind: "war".into(),
            title: format!("侵攻#{}", i),
            message: format!("war#{}", i),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: false,
        });
    }
    assert_eq!(insert_user_notifications(&pool, 5, &bulk).await.unwrap(), 127);

    cleanup_old_data(&pool, 5).await;

    let s1_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(s1_left, 0, "保持世代外の旧シーズン通知は削除されるべきです");

    let (u2_items, u2_unread) = list_user_notifications(&pool, 5, 2, 100).await.unwrap();
    // war:30 + faction:30 + diplomacy:7 = 67件
    assert_eq!(u2_items.len(), 67, "各カテゴリ最新30件までトリム・取得されるべきです");
    assert_eq!(u2_unread, 67);
    let war_titles: Vec<&str> = u2_items
        .iter()
        .filter(|n| n.kind == "war" && n.title != "参戦要請")
        .map(|n| n.title.as_str())
        .collect();
    let faction_titles: Vec<&str> = u2_items
        .iter()
        .filter(|n| n.kind == "faction" && n.title != "同盟招待")
        .map(|n| n.title.as_str())
        .collect();
    let diplomacy_titles: Vec<&str> = u2_items
        .iter()
        .filter(|n| matches!(n.kind.as_str(), "ceasefire" | "cession") || matches!(n.title.as_str(), "同盟招待" | "参戦要請"))
        .map(|n| n.title.as_str())
        .collect();
    assert_eq!(war_titles.len(), 30);
    assert_eq!(war_titles[0], "侵攻#65");
    assert_eq!(war_titles[29], "侵攻#36");
    assert_eq!(faction_titles.len(), 30);
    assert_eq!(faction_titles[0], "通知#55");
    assert_eq!(faction_titles[29], "通知#26");
    assert_eq!(diplomacy_titles.len(), 7);
    assert_eq!(&diplomacy_titles[5..], &["参戦要請", "同盟招待"]);
    assert_eq!(diplomacy_titles[0], "外交#5");
    assert_eq!(diplomacy_titles[4], "外交#1");

    // 4) ID 指定既読・全既読・クリア・シーズンリセット
    let mut conn = pool.acquire().await.unwrap();
    let updated_one = mark_user_notifications_read(&mut conn, 5, 2, false, &[u2_items[0].id])
        .await
        .unwrap();
    drop(conn);
    assert_eq!(updated_one, 1);
    let (_, u2_unread_after_one) = list_user_notifications(&pool, 5, 2, 60).await.unwrap();
    assert_eq!(u2_unread_after_one, 66);

    let mut conn = pool.acquire().await.unwrap();
    let updated_all = mark_user_notifications_read(&mut conn, 5, 2, true, &[])
        .await
        .unwrap();
    assert_eq!(updated_all, 66);

    let cleared = clear_user_notifications(&mut conn, 5, 2).await.unwrap();
    drop(conn);
    assert_eq!(cleared, 67);
    let (u2_after_clear, _) = list_user_notifications(&pool, 5, 2, 60).await.unwrap();
    assert!(u2_after_clear.is_empty());

    // 5) 先頭500ユーザーが「合計>50・各カテゴリ<=50」で埋まっていても、501人目以降がページングで掃除されること
    {
        let mut tx = pool.begin().await.unwrap();
        for uid in 10..=510i64 {
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 0, ?)",
            )
            .bind(uid)
            .bind(format!("p{}", uid))
            .bind(&now)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        // 先頭500人 (10..=509) に war:26 + faction:25 = 合計51件（いずれもカテゴリ閾値50以下）を投入
        for uid in 10..=509i64 {
            for i in 0..26 {
                sqlx::query(
                    "INSERT INTO user_notifications (season_id, user_id, kind, title, message, is_read, created_at) VALUES (5, ?, 'war', 'w', ?, 0, ?)",
                )
                .bind(uid)
                .bind(format!("w{}", i))
                .bind(&now)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            for i in 0..25 {
                sqlx::query(
                    "INSERT INTO user_notifications (season_id, user_id, kind, title, message, is_read, created_at) VALUES (5, ?, 'faction', 'f', ?, 0, ?)",
                )
                .bind(uid)
                .bind(format!("f{}", i))
                .bind(&now)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
        }
        // 501人目 (510) に war:60件 を投入（カテゴリ閾値50超なので30件にトリムされるべき）
        for i in 0..60 {
            sqlx::query(
                "INSERT INTO user_notifications (season_id, user_id, kind, title, message, is_read, created_at) VALUES (5, 510, 'war', 'w', ?, 0, ?)",
            )
            .bind(format!("tail{}", i))
            .bind(&now)
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }
    cleanup_old_data(&pool, 5).await;
    let tail_left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_notifications WHERE season_id = 5 AND user_id = 510",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        tail_left, 30,
        "先頭500人が合計>50で埋まっていても501人目以降の超過通知は30件へトリムされるべきです"
    );

    // 5) highlight_cells 付きの通知の挿入・重複排除・取得
    let hl_inserted = insert_user_notifications(
        &pool,
        5,
        &[
            NewUserNotification {
                user_id: 1,
                kind: "war".into(),
                title: "侵略された！".into(),
                message: "「敵国」に領土を奪われました！".into(),
                action_kind: None,
                action_target_id: None,
                highlight_cells: Some("[[10,20]]".into()),
                is_read: false,
            },
            // 同一座標の重複は排除されること
            NewUserNotification {
                user_id: 1,
                kind: "war".into(),
                title: "侵略された！".into(),
                message: "「敵国」に領土を奪われました！".into(),
                action_kind: None,
                action_target_id: None,
                highlight_cells: Some("[[10,20]]".into()),
                is_read: false,
            },
            // 同一メッセージでも別座標なら別通知として保持されること
            NewUserNotification {
                user_id: 1,
                kind: "war".into(),
                title: "侵略された！".into(),
                message: "「敵国」に領土を奪われました！".into(),
                action_kind: None,
                action_target_id: None,
                highlight_cells: Some("[[30,40],[31,40]]".into()),
                is_read: false,
            },
        ],
    )
    .await
    .unwrap();
    assert_eq!(hl_inserted, 2);

    let (u1_hl_items, _) = list_user_notifications(&pool, 5, 1, 60).await.unwrap();
    assert_eq!(u1_hl_items[0].highlight_cells, Some(vec![[30, 40], [31, 40]]));
    assert_eq!(u1_hl_items[1].highlight_cells, Some(vec![[10, 20]]));
    assert_eq!(u1_hl_items[2].highlight_cells, None);

    let mut tx = begin_immediate(&pool).await.unwrap();
    reset_season_entities_in_tx(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    let remaining_total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(remaining_total, 0);
}

#[tokio::test]
async fn alliance_requests_keep_their_visible_diplomacy_history_after_cleanup() {
    let pool = init_memory_db().await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'applicant', 'h', 30, 7, ?)")
        .bind(now_rfc3339())
        .execute(&pool)
        .await
        .unwrap();
    let notice = |title: &str, faction| NewUserNotification {
        user_id: 1,
        kind: "faction".into(),
        title: title.into(),
        message: title.into(),
        action_kind: None,
        action_target_id: faction,
        highlight_cells: None,
        is_read: false,
    };
    let mut rows = vec![
        notice("同盟加盟申請", Some(7)),
        notice("同盟加盟申請の結果", Some(7)),
        notice("同盟加盟申請の取り下げ", Some(7)),
    ];
    // 勢力の履歴が多くても同盟通知は外交枠。所属変更で非表示になった申請も別に整理する。
    rows.extend((0..55).map(|_| notice("勢力加入", None)));
    rows.extend((0..55).map(|_| notice("同盟加盟申請", Some(8))));
    for (i, row) in rows.iter_mut().enumerate() {
        row.message = format!("{} #{i}", row.title);
    }
    assert_eq!(insert_user_notifications(&pool, 1, &rows).await.unwrap(), 113);
    let (before, unread) = list_user_notifications(&pool, 1, 1, 30).await.unwrap();
    assert_eq!(before.len(), 33);
    assert_eq!(unread, 58);
    cleanup_old_data(&pool, 1).await;
    let (after, unread) = list_user_notifications(&pool, 1, 1, 30).await.unwrap();
    assert_eq!(after.len(), 33);
    assert_eq!(unread, 33);
    assert_eq!(after.iter().filter(|n| n.action_target_id == Some(7)).count(), 3);
    assert!(after.iter().all(|n| n.action_target_id != Some(8)));
    let hidden: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE action_target_id = 8")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hidden, 30);

    sqlx::query("UPDATE users SET faction_id = 0 WHERE id = 1").execute(&pool).await.unwrap();
    let legacy = [notice("同盟加盟申請", None), notice("同盟加盟申請の結果", Some(0))];
    insert_user_notifications(&pool, 1, &legacy).await.unwrap();
    let (guest, unread) = list_user_notifications(&pool, 1, 1, 30).await.unwrap();
    assert!(guest.iter().all(|n| n.title == "勢力加入"));
    assert_eq!(unread, 30);
}

#[tokio::test]
async fn insert_user_notifications_for_all_users_in_tx_broadcasts_to_all_registered_users() {
    let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
    create_schema(&pool).await.unwrap();

    // ユーザー 0 人のときは 0 件で正常終了する
    let mut tx0 = begin_immediate(&pool).await.unwrap();
    let inserted0 = insert_user_notifications_for_all_users_in_tx(
        &mut tx0,
        1,
        "info",
        "AP設定変更",
        "AP 設定を変更した（上限 100 AP → 120 AP）",
    )
    .await
    .unwrap();
    tx0.commit().await.unwrap();
    assert_eq!(inserted0, 0);

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'alice', 'h', 0, 100, '2026-01-01T00:00:00Z'), (2, 'bob', 'h', 0, 100, '2026-01-01T00:00:00Z')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut tx1 = begin_immediate(&pool).await.unwrap();
    let inserted = insert_user_notifications_for_all_users_in_tx(
        &mut tx1,
        1,
        "info",
        "AP設定変更",
        "AP 設定を変更した（上限 100 AP → 120 AP）",
    )
    .await
    .unwrap();
    tx1.commit().await.unwrap();
    assert_eq!(inserted, 2);

    for uid in [1_i64, 2_i64] {
        let (items, unread) = list_user_notifications(&pool, 1, uid, 60).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(unread, 1);
        assert_eq!(items[0].kind, "info");
        assert_eq!(items[0].title, "AP設定変更");
        assert_eq!(items[0].message, "AP 設定を変更した（上限 100 AP → 120 AP）");
        assert!(!items[0].read);
    }
}

#[tokio::test]
async fn mark_action_notifications_read_in_tx_only_affects_scoped_managers() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    for uid in [1i64, 2, 10] {
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 30, 0, ?)",
        )
        .bind(uid)
        .bind(format!("u{}", uid))
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    }
    // 申請者(10)に対する join_request 通知が、勢力A管理者(1)と勢力B管理者(2)の双方に存在する状態を想定
    insert_user_notifications(
        &pool,
        1,
        &[
            NewUserNotification {
                user_id: 1,
                kind: "join_request".into(),
                title: "参加申請".into(),
                message: "A".into(),
                action_kind: Some("join_request".into()),
                action_target_id: Some(10),
                highlight_cells: None,
                is_read: false,
            },
            NewUserNotification {
                user_id: 2,
                kind: "join_request".into(),
                title: "参加申請".into(),
                message: "B".into(),
                action_kind: Some("join_request".into()),
                action_target_id: Some(10),
                highlight_cells: None,
                is_read: false,
            },
        ],
    )
    .await
    .unwrap();

    // 勢力A管理者(1)限定で既読化しても勢力B管理者(2)の通知は未読のまま残ること
    let mut tx = begin_immediate(&pool).await.unwrap();
    let updated = mark_action_notifications_read_in_tx(&mut tx, 1, "join_request", 10, Some(&[1]))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(updated, 1);

    let (_, unread_a) = list_user_notifications(&pool, 1, 1, 20).await.unwrap();
    let (_, unread_b) = list_user_notifications(&pool, 1, 2, 20).await.unwrap();
    assert_eq!(unread_a, 0);
    assert_eq!(unread_b, 1);

    // バッチ版も宛先ユーザー(2)のみを既読化すること
    let mut tx = begin_immediate(&pool).await.unwrap();
    let updated_batch =
        mark_action_notifications_read_for_targets_in_tx(&mut tx, 1, "join_request", &[10], &[2])
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(updated_batch, 1);
    let (_, unread_b_after) = list_user_notifications(&pool, 1, 2, 20).await.unwrap();
    assert_eq!(unread_b_after, 0);
}

#[tokio::test]
async fn cleanup_separates_visible_diplomacy_and_hidden_old_faction_notifications() {
    let pool = init_memory_db().await.unwrap();
    let now = now_rfc3339();
    // ユーザー 1 は現在勢力 2 に所属
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 2, ?)",
    )
    .bind(&now)
    .execute(&pool)
    .await
    .unwrap();

    // 可視の外交通知 30 件 + 旧所属(勢力1)宛ての非表示申請通知 30 件 = 合計 60 件
    let mut rows = Vec::new();
    for i in 0..30 {
        rows.push(NewUserNotification {
            user_id: 1,
            kind: "ceasefire".into(),
            title: format!("外交通知{}", i),
            message: "msg".into(),
            action_kind: None,
            action_target_id: None,
            highlight_cells: None,
            is_read: true,
        });
        rows.push(NewUserNotification {
            user_id: 1,
            kind: "faction".into(),
            title: "同盟加盟申請".into(),
            message: format!("old{}", i),
            action_kind: Some("alliance_join_request".into()),
            action_target_id: Some(1),
            highlight_cells: None,
            is_read: true,
        });
    }
    insert_user_notifications(&pool, 1, &rows).await.unwrap();

    cleanup_old_data(&pool, 1).await;
    let total_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(total_after, 60, "可視30件と非表示30件は別枠なので整理されない");

    // 所属が勢力 1 に戻ると可視の外交カテゴリが 60 件（ceasefire 30 件＋同盟加盟申請 30 件）になり、最新 30 件へ整理される
    sqlx::query("UPDATE users SET faction_id = 1 WHERE id = 1")
        .execute(&pool)
        .await
        .unwrap();

    cleanup_old_data(&pool, 1).await;
    let total_rejoined: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_notifications WHERE season_id = 1 AND user_id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(total_rejoined, 30, "同一の可視外交カテゴリが閾値を超えた場合は最新30件のみ残る");
}

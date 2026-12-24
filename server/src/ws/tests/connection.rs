use super::super::{action::*, connection::*};
use super::helpers::*;
use crate::board::{ActionMode, Board};
use crate::db::init_memory_db;
use crate::map_gen::MapGenParams;
use crate::protocol::{encode_cell_diff_batch, encode_event_json, encode_tick_sync, ClientActionMsg, AP_UNCHANGED, OP_SERVER_PONG, STATUS_ERROR};
use crate::season::SeasonPhase;
use crate::state::{AppState, MAX_WS_ANON_TOTAL};
use axum::body::Bytes;
use chrono::Utc;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

fn reserve_connection(state: &Arc<AppState>) -> WsConnectionGuard {
    WsConnectionGuard::try_reserve(state, "127.0.0.1".into()).unwrap()
}

#[tokio::test]
async fn stalled_upgrade_releases_reserved_slots_at_setup_deadline() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let mut guard = reserve_connection(&state);
    state.ws_ip_counts.insert(guard.ip.clone(), 1);
    guard.ip_counted = true;
    assert!(guard.try_reserve_user(1));

    tokio::time::pause();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    run_connection(deadline, rx, guard, None, Some(1)).await;
    let finished = tokio::time::Instant::now();
    assert!((deadline..=deadline + Duration::from_millis(2)).contains(&finished));
    assert!(tx.is_closed());
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 0);
    assert!(state.ws_ip_counts.is_empty());
    assert!(state.ws_user_slots.is_empty());
}

#[tokio::test]
async fn failed_ws_reservations_do_not_raise_persisted_peak() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let mut pending = reserve_connection(&state);
    assert!(pending.try_reserve_user(1));
    let mut anon = reserve_connection(&state);
    assert!(anon.try_acquire_anon_slot());
    assert_eq!(state.online_count.load(Ordering::Acquire), 0);
    assert_eq!(state.anon_online_count.load(Ordering::Acquire), 0);
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 2);
    drop(anon);
    assert_eq!(state.ws_anon_slots.load(Ordering::Acquire), 0);

    let mut failed = reserve_connection(&state);
    assert!(failed.try_reserve_user(2));
    failed.mark_connected();
    drop(failed);
    assert!(state.ws_user_counts.is_empty());
    state.flush_access_stats().await.unwrap();
    let peak: i64 = sqlx::query_scalar("SELECT MAX(peak) FROM account_access_stats")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(peak, 0);

    // 未成立の予約もユーザー別上限には含める。
    let reservations: Vec<_> = (1..crate::state::MAX_WS_PER_USER)
        .map(|_| {
            let mut guard = reserve_connection(&state);
            assert!(guard.try_reserve_user(1));
            guard
        })
        .collect();
    let mut active = reserve_connection(&state);
    assert!(!active.try_reserve_user(1));
    drop(reservations);
    assert!(active.try_reserve_user(1));
    active.mark_connected();
    active.mark_user_online();
    let mgen = state.map_generation.load(Ordering::Acquire);
    assert_eq!(*state.ws_user_counts.get(&(mgen, 1)).unwrap(), 1);
    assert_eq!(state.account_access_stats().1.last(), Some(&Some(1)));
    drop(active);
    assert!(state.ws_user_counts.is_empty());
    assert!(state.pending_last_disconnected.contains_key(&1));
    drop(pending);
    assert!(state.ws_user_slots.is_empty());
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 0);
    assert_eq!(state.online_count.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn regeneration_keeps_only_the_real_peak_and_new_online_accounts() {
    let path = std::env::temp_dir().join(format!("access-{}.db", rand::random::<u64>()));
    let minute = 40_000_000;
    let make_state = |pool, now| {
        let board = Board::from_terrain(100, 100, &[1; 10000]);
        let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
        state.access_minute_override.store(now, Ordering::Relaxed);
        state
    };
    let state = make_state(crate::db::init_db(&path).await.unwrap(), minute);
    state.restore_access_stats().await.unwrap();
    let connect = |uid| {
        let mut guard = reserve_connection(&state);
        assert!(guard.try_reserve_user(uid));
        guard.mark_connected();
        guard.mark_user_online();
        guard
    };
    let old = [connect(1), connect(1), connect(2)];
    let (release, wait) = tokio::sync::oneshot::channel();
    let delayed = tokio::spawn(async move {
        wait.await.unwrap();
        drop(old);
    });
    state.regenerate_map(MapGenParams::default_with_seed(2)).await.unwrap();
    let first = connect(1);
    let second = connect(1);
    release.send(()).unwrap();
    delayed.await.unwrap();
    drop(first);
    // 旧世代が世代照合済みで統計ロック待ちだった場合も再確認する。
    state.record_account_presence(0, false);
    state.access_minute_override.store(minute + 1, Ordering::Relaxed);
    state.flush_access_stats().await.unwrap();
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT unix_minute, peak FROM account_access_stats ORDER BY unix_minute",
    ).fetch_all(&state.pool).await.unwrap();
    assert_eq!(rows, [(minute, 2), (minute + 1, 1)]);
    drop(second);
    state.access_minute_override.store(minute + 2, Ordering::Relaxed);
    state.flush_access_stats().await.unwrap();
    state.pool.close().await;

    let reopened = make_state(crate::db::init_db(&path).await.unwrap(), minute + 2);
    // 起動時には統計の復元より先にシーズンが切り替わることがある。
    reopened.regenerate_map(MapGenParams::default_with_seed(3)).await.unwrap();
    reopened.restore_access_stats().await.unwrap();
    assert_eq!(reopened.account_access_stats(), (minute * 60, vec![Some(2), Some(1), Some(0)]));
    let mut active = reserve_connection(&reopened);
    assert!(active.try_reserve_user(1));
    active.mark_connected();
    active.mark_user_online();
    assert_eq!(reopened.account_access_stats().1.last(), Some(&Some(1)));
    drop(active);
    reopened.pool.close().await;
    crate::state::remove_test_db(&path).await;
}

#[tokio::test]
async fn delayed_session_lookup_cannot_replace_new_generation_client_meta() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &[1; 10000]);
    let state = Arc::new(AppState::new(test_config(), pool, board, MapGenParams::default_with_seed(1), 1));
    let create_user = |token: &'static str| {
        let state = state.clone();
        async move {
            let now = Utc::now().to_rfc3339();
            sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (1, 'u1', 'h', ?)")
                .bind(&now).execute(&state.pool).await.unwrap();
            sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)")
                .bind(crate::auth::hash_session_token(token)).bind(now).execute(&state.pool).await.unwrap();
        }
    };
    create_user("old").await;
    let fetched = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *state.session_lookup_hook.lock() = Some((fetched.clone(), resume.clone()));
    let mut old = reserve_connection(&state);
    let mut delayed = tokio::spawn(async move {
        let uid = old.state.try_resolve_active_user_session("old").await.unwrap().unwrap();
        assert!(old.try_reserve_user(uid));
        old.state.record_user_client_meta(
            uid, old.session_season_id, old.session_map_gen,
            "192.0.2.1".to_owned(), Some("Old/1".to_owned()),
        );
    });
    tokio::select! {
        _ = fetched.notified() => {}
        result = &mut delayed => panic!("旧照会が停止せず終了: {result:?}"),
    }
    state.regenerate_map(MapGenParams::default_with_seed(2)).await.unwrap();
    create_user("new").await;
    let mut new = reserve_connection(&state);
    let uid = state.try_resolve_active_user_session("new").await.unwrap().unwrap();
    assert!(new.try_reserve_user(uid));
    state.record_user_client_meta(
        uid, new.session_season_id, new.session_map_gen,
        "192.0.2.2".to_owned(), Some("New/2".to_owned()),
    );
    // 盤面公開と旧世代の後片付けの間に接続した場合も新しい値を残す。
    state.clear_all_season_cooldowns();
    resume.notify_one();
    delayed.await.unwrap();
    assert_eq!(state.flush_pending_client_meta().await.unwrap(), 1);
    assert!(state.pending_client_meta.is_empty());
    let saved: (String, String) = sqlx::query_as(
        "SELECT last_ip, last_user_agent FROM users WHERE id = 1",
    ).fetch_one(&state.pool).await.unwrap();
    assert_eq!(saved, ("192.0.2.2".to_owned(), "New/2".to_owned()));
}

#[tokio::test]
async fn ws_action_rejected_after_logout_session_removal() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let token = "test_session_token_abc".to_string();
    let token_hash = crate::auth::hash_session_token(&token);
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)")
        .bind(&token_hash)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_user_session(token.clone(), 1, Utc::now().timestamp() + 3600);

    // ログアウト前はセッションが有効
    assert_eq!(state.resolve_active_user_session(&token).await, Some(1));

    // ログアウト相当（DB 削除 + キャッシュ削除）
    sqlx::query("DELETE FROM sessions WHERE token = ?")
        .bind(&token_hash)
        .execute(&state.pool)
        .await
        .unwrap();
    state.invalidate_user_session(&token);

    let active_uid = state.resolve_active_user_session(&token).await;
    assert_eq!(active_uid, None);

    let msg = ClientActionMsg {
        x: 15,
        y: 15,
        mode: ActionMode::Paint,
        color_id: 5,
        confirm_war: None, expected_faction_id: None, condition: None,
    };
    let reply = process_cell_action(&state, "127.0.0.1", active_uid, msg).await;
    assert_eq!(reply[1], STATUS_ERROR, "ログアウト後はアクションが拒否されるべきです");

    let cell = {
        let b = state.board.read();
        b.cells[b.idx(15, 15)]
    };
    assert_eq!(cell.faction_id, 0, "拒否されたアクションで盤面が変更されてはいけません");
}

#[tokio::test]
async fn pre_queued_broadcast_drain_drops_stale_tick_sync_and_discard_clears_direct_events() {
    let (bcast_tx, mut bcast_rx) = tokio::sync::broadcast::channel::<Bytes>(16);
    let (diff_tx, mut diff_rx) = tokio::sync::broadcast::channel::<Bytes>(16);
    let stale_sync = Bytes::from(encode_tick_sync(1, 10, 0, 1000, 1));
    let event1 = Bytes::from(encode_event_json(r#"{"type":"faction_updated","faction_id":1}"#));
    let event2 = Bytes::from(encode_event_json(r#"{"type":"war_declared","attacker_faction_id":1}"#));
    bcast_tx.send(stale_sync).unwrap();
    bcast_tx.send(event1.clone()).unwrap();
    bcast_tx.send(Bytes::from(encode_tick_sync(2, 11, 0, 2000, 1))).unwrap();
    bcast_tx.send(event2.clone()).unwrap();

    let lag_counter = std::sync::atomic::AtomicU64::new(0);
    let event_lag_counter = std::sync::atomic::AtomicU64::new(0);
    let (drained, tick_drained) = drain_pre_queued_broadcast(
        &mut bcast_rx,
        &bcast_tx,
        &mut diff_rx,
        &diff_tx,
        &lag_counter,
        &event_lag_counter,
    );
    assert!(tick_drained);
    assert_eq!(drained, vec![event1, event2]);
    assert_eq!(lag_counter.load(Ordering::Relaxed), 0);
    assert_eq!(event_lag_counter.load(Ordering::Relaxed), 0);

    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(8);
    let overflowed = AtomicBool::new(true);
    direct_tx
        .try_send(Bytes::from(encode_event_json(r#"{"type":"core_attacked"}"#)))
        .unwrap();
    discard_pending_direct_events(&mut direct_rx, &overflowed);
    assert!(direct_tx.try_send(Bytes::new()).is_err());
    assert!(direct_rx.try_recv().is_err());
    assert!(!overflowed.load(Ordering::Acquire));
}

#[test]
fn drain_direct_events_on_overflow_clears_stale_notifications_and_reply_channel_rejects_full() {
    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(4);
    direct_tx
        .try_send(Bytes::from(encode_event_json(r#"{"type":"core_attacked"}"#)))
        .unwrap();
    direct_tx
        .try_send(Bytes::from(encode_event_json(r#"{"type":"faction_updated"}"#)))
        .unwrap();
    drain_direct_events_on_overflow(&mut direct_rx);
    assert!(direct_rx.try_recv().is_err());

    let (reply_tx, _reply_rx) = mpsc::channel::<Bytes>(1);
    assert!(try_enqueue_reply(&reply_tx, Bytes::from_static(&[OP_SERVER_PONG])));
    assert!(!try_enqueue_reply(&reply_tx, Bytes::from_static(&[OP_SERVER_PONG])));
}

#[tokio::test]
async fn ws_handler_enforces_anon_ws_limit_and_protects_authenticated_slots() {
    use crate::state::MAX_WS_ANON_TOTAL;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let now = Utc::now().to_rfc3339();
    let exp = (Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'ws_auth_u', 'h', 30, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch(?))")
        .bind(crate::auth::hash_session_token("tok_ws_auth"))
        .bind(&now)
        .bind(&exp)
        .execute(&state.pool)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    async fn send_ws_upgrade(addr: SocketAddr, cookie_header: Option<&str>) -> String {
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let cookie_line = cookie_header
            .map(|c| format!("Cookie: {}\r\n", c))
            .unwrap_or_default();
        let req = format!(
            "GET /ws HTTP/1.1\r\nHost: {}\r\nOrigin: http://{}\r\n{}Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            addr, addr, cookie_line
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = [0u8; 512];
        let n = stream.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).to_string()
    }

    // 匿名枠に空きがあっても DB 障害時は匿名に降格せず、復旧後に再認証できる。
    sqlx::query("ALTER TABLE sessions RENAME TO unavailable_sessions")
        .execute(&state.pool).await.unwrap();
    let failed = send_ws_upgrade(addr, Some("seiryokuzu_session=tok_ws_auth")).await;
    assert!(failed.starts_with("HTTP/1.1 503"), "{failed}");
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 0);
    assert_eq!(state.ws_anon_slots.load(Ordering::Acquire), 0);
    sqlx::query("ALTER TABLE unavailable_sessions RENAME TO sessions")
        .execute(&state.pool).await.unwrap();

    // 匿名枠上限に達した状態を再現（総枠 MAX_WS_TOTAL=2000 にはまだ空きがある）
    state.ws_total_slots.store(MAX_WS_ANON_TOTAL, Ordering::Release);
    state.ws_anon_slots.store(MAX_WS_ANON_TOTAL, Ordering::Release);
    state.anon_online_count.store(MAX_WS_ANON_TOTAL, Ordering::Release);
    state.online_count.store(MAX_WS_ANON_TOTAL, Ordering::Release);

    // 1) 匿名 WS は 503 で拒否され、カウンタがリークしない
    let anon_resp = send_ws_upgrade(addr, None).await;
    assert!(
        anon_resp.starts_with("HTTP/1.1 503"),
        "匿名枠上限時は 503 を返す必要があります: {}",
        anon_resp
    );
    assert_eq!(state.anon_online_count.load(Ordering::Acquire), MAX_WS_ANON_TOTAL);
    assert_eq!(state.online_count.load(Ordering::Acquire), MAX_WS_ANON_TOTAL);

    // 2) 認証済み WS は同じ状況でも 101 Switching Protocols で接続可能
    let auth_resp = send_ws_upgrade(addr, Some("seiryokuzu_session=tok_ws_auth")).await;
    assert!(
        auth_resp.starts_with("HTTP/1.1 101"),
        "匿名枠満杯時でも認証済みユーザーは接続できる必要があります: {}",
        auth_resp
    );

    server_handle.abort();
}

#[tokio::test]
async fn process_cell_action_rejected_during_shutdown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'sd_u', 'h', 30, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 5, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    state.trigger_shutdown();
    let reply = process_cell_action_for_user(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
    )
    .await;
    assert_eq!(reply[1], STATUS_ERROR);
    let b = state.board.read();
    let idx = b.idx(10, 10);
    assert_eq!(b.cells[idx].faction_id, 0, "シャットダウン中は盤面を変更してはいけません");
}

#[tokio::test]
async fn revoke_ws_session_clears_auth_and_enqueues_session_revoked_event() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let (reply_tx, mut reply_rx) = mpsc::channel::<Bytes>(8);
    let mut guard = reserve_connection(&state);
    assert!(guard.try_reserve_user(42));
    guard.mark_connected();
    let mut tok = Some("tok_rev".to_string());
    let mut uid = Some(42);

    let anon_ok = revoke_ws_session(&mut guard, &mut tok, &mut uid, &reply_tx);
    assert!(anon_ok);
    assert!(tok.is_none());
    assert!(uid.is_none());
    assert!(guard.user_id.is_none());
    assert!(guard.anon_counted);
    assert_eq!(guard.state.anon_online_count.load(Ordering::Acquire), 1);

    let frame = reply_rx.try_recv().expect("session_revoked フレームが積まれるべきです");
    assert_eq!(frame.first(), Some(&crate::protocol::OP_SERVER_EVENT_JSON));
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "session_revoked");
}

#[tokio::test]
async fn revoke_ws_session_returns_false_when_anon_quota_is_full() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.ws_anon_slots.store(MAX_WS_ANON_TOTAL, Ordering::Release);
    state
        .anon_online_count
        .store(MAX_WS_ANON_TOTAL, Ordering::Release);
    let (reply_tx, mut reply_rx) = mpsc::channel::<Bytes>(8);
    let mut guard = reserve_connection(&state);
    assert!(guard.try_reserve_user(99));
    guard.mark_connected();
    let mut tok = Some("tok_full".to_string());
    let mut uid = Some(99);

    let anon_ok = revoke_ws_session(&mut guard, &mut tok, &mut uid, &reply_tx);
    assert!(!anon_ok, "匿名枠満杯時は false（切断対象）を返すべきです");
    assert!(!guard.anon_counted);
    assert_eq!(
        guard.state.anon_online_count.load(Ordering::Acquire),
        MAX_WS_ANON_TOTAL
    );
    let frame = reply_rx
        .try_recv()
        .expect("切断前でも session_revoked イベントは積まれるべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "session_revoked");
}

#[tokio::test]
async fn revoke_ws_session_returns_false_when_reply_channel_is_full() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let (reply_tx, _reply_rx) = mpsc::channel::<Bytes>(1);
    reply_tx.try_send(Bytes::from_static(b"full")).unwrap();
    let mut guard = reserve_connection(&state);
    assert!(guard.try_reserve_user(77));
    guard.mark_connected();
    let mut tok = Some("tok_reply_full".to_string());
    let mut uid = Some(77);

    let anon_ok = revoke_ws_session(&mut guard, &mut tok, &mut uid, &reply_tx);
    assert!(
        !anon_ok,
        "reply_tx 満杯で session_revoked を送れない場合は false を返して即切断すべきです"
    );
    assert!(!guard.anon_counted);
}

#[test]
fn diff_channel_lag_preserves_important_events_in_pre_queue_drain() {
    let (event_tx, mut event_rx) = tokio::sync::broadcast::channel::<Bytes>(16);
    let (diff_tx, mut diff_rx) = tokio::sync::broadcast::channel::<Bytes>(4096);
    let lag_counter = AtomicU64::new(0);
    let event_lag_counter = AtomicU64::new(0);

    // 古い tick_sync と重要イベントを送信
    let _ = event_tx.send(Bytes::from(encode_tick_sync(1, 10, AP_UNCHANGED, 0, 1)));
    let _ = event_tx.send(Bytes::from(encode_event_json(
        r#"{"type":"war_declared","attacker_faction_id":1,"defender_faction_id":2}"#,
    )));

    // 差分チャネルのみ容量 (4096) を超えるフレームを流してラグさせる
    for ver in 1u64..=4200u64 {
        let _ = diff_tx.send(Bytes::from(encode_cell_diff_batch(ver, &[])));
    }

    let (drained, _) = drain_pre_queued_broadcast(
        &mut event_rx,
        &event_tx,
        &mut diff_rx,
        &diff_tx,
        &lag_counter,
        &event_lag_counter,
    );

    assert_eq!(lag_counter.load(Ordering::Relaxed), 1);
    assert_eq!(
        event_lag_counter.load(Ordering::Relaxed),
        0,
        "差分チャネルのラグで重要イベントラグカウンタが増えてはいけません"
    );

    let mut types = Vec::new();
    for frame in &drained {
        if frame.first().copied() == Some(crate::protocol::OP_SERVER_EVENT_JSON) {
            let v: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            types.push(v["type"].as_str().unwrap().to_string());
        }
    }
    assert!(
        types.contains(&"war_declared".to_string()),
        "差分チャネルがラグしても重要イベント (war_declared) は保持されるべきです: {:?}",
        types
    );
    assert!(
        types.contains(&"resync_required".to_string()),
        "差分チャネルがラグした場合は resync_required が送信されるべきです"
    );
    assert!(
        !types.contains(&"metadata_resync_required".to_string()),
        "差分チャネルのみのラグでは metadata_resync_required を不要に送らないべきです"
    );
}

#[tokio::test]
async fn online_users_broadcaster_debounces_burst_changes() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let mut bcast_rx = state.broadcast_tx.subscribe();

    let task = tokio::spawn(run_online_users_broadcaster(
        Arc::clone(&state),
        Duration::from_millis(40),
    ));
    tokio::task::yield_now().await;

    state.ws_user_counts.insert((0, 1), 1);
    state.notify_online_users_changed();
    state.ws_user_counts.insert((0, 2), 1);
    state.notify_online_users_changed();
    state.ws_user_counts.insert((0, 3), 1);
    state.notify_online_users_changed();

    let frame = tokio::time::timeout(Duration::from_millis(400), bcast_rx.recv())
        .await
        .expect("デバウンス後にブロードキャストが届くべきです")
        .unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "online_users");
    assert_eq!(ev["count"], 3);

    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(
        bcast_rx.try_recv().is_err(),
        "バースト通知は 1 回のブロードキャストに集約されるべきです"
    );

    state.trigger_shutdown();
    tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .expect("シャットダウン通知で終了するべきです")
        .unwrap();
}

#[tokio::test]
async fn online_users_broadcaster_suppresses_transient_flicker() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.ws_user_counts.insert((0, 10), 1);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    // DB 初期化後に仮想時刻へ切り替え、デバウンス期限とタスク開始・集約完了を決定的に観測する
    tokio::time::pause();

    let started_notified = state.online_users_debounce_done.notified();
    tokio::pin!(started_notified);
    started_notified.as_mut().enable();
    let task = tokio::spawn(run_online_users_broadcaster(
        Arc::clone(&state),
        Duration::from_millis(50),
    ));
    if !state.online_users_broadcaster_started.load(Ordering::Acquire) {
        started_notified.await;
    }
    assert!(state.online_users_broadcaster_started.load(Ordering::Acquire));

    let wait_for_cycle = |state: &Arc<AppState>, target_cycle: u64| {
        let st = Arc::clone(state);
        async move {
            loop {
                let n = st.online_users_debounce_done.notified();
                tokio::pin!(n);
                n.as_mut().enable();
                if st.online_users_debounce_cycles.load(Ordering::Acquire) >= target_cycle {
                    return;
                }
                n.await;
            }
        }
    };

    // 1 -> 0 -> 1 のリロード相当の揺れをデバウンス時間内に発生させる
    state.ws_user_counts.remove(&(0, 10));
    state.notify_online_users_changed();
    tokio::time::advance(Duration::from_millis(10)).await;
    state.ws_user_counts.insert((0, 10), 1);
    state.notify_online_users_changed();

    // 仮想時刻をデバウンス期限後へ進めて1回目とスリープ中2回目通知の再デバウンス完了まで観測する
    tokio::time::advance(Duration::from_millis(50)).await;
    wait_for_cycle(&state, 1).await;
    tokio::time::advance(Duration::from_millis(50)).await;
    wait_for_cycle(&state, 2).await;
    assert!(
        bcast_rx.try_recv().is_err(),
        "1->0->1 で元の人数に戻った場合はブロードキャストを送らないべきです"
    );

    // 1 -> 2 -> 1 の一時的な増加中に新規接続したクライアントの初期配信・最終表示が確定人数 1 へ収束すること
    let cycles_before_case2 = state.online_users_debounce_cycles.load(Ordering::Acquire);
    state.ws_user_counts.insert((0, 20), 1);
    state.notify_online_users_changed();
    let mut late_client_rx = state.broadcast_tx.subscribe();
    let mut late_client_count = state.initial_online_user_count();
    assert_eq!(
        late_client_count, 1,
        "集約中の一時的な人数 2 ではなく集約済み人数 1 が初期配信されるべきです"
    );
    tokio::time::advance(Duration::from_millis(10)).await;
    state.ws_user_counts.remove(&(0, 20));
    state.notify_online_users_changed();

    tokio::time::advance(Duration::from_millis(50)).await;
    wait_for_cycle(&state, cycles_before_case2 + 1).await;
    tokio::time::advance(Duration::from_millis(50)).await;
    wait_for_cycle(&state, cycles_before_case2 + 2).await;
    while let Ok(frame) = late_client_rx.try_recv() {
        let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
        if ev["type"] == "online_users" {
            late_client_count = ev["count"].as_u64().unwrap() as usize;
        }
    }
    assert_eq!(
        late_client_count, 1,
        "1->2->1 の途中で新規接続したクライアントも確定人数 1 へ収束すべきです"
    );
    assert!(
        bcast_rx.try_recv().is_err(),
        "1->2->1 で確定人数が変わらないときは全体再配信を抑止すべきです"
    );

    // 実際に人数が 1 -> 2 に変化したまま期限を過ぎれば、期限前には出ず期限後に配信される
    let cycles_before_case3 = state.online_users_debounce_cycles.load(Ordering::Acquire);
    state.ws_user_counts.insert((0, 30), 1);
    state.notify_online_users_changed();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(40)).await;
    tokio::task::yield_now().await;
    assert!(
        bcast_rx.try_recv().is_err(),
        "デバウンス期限到達前は配信されないべきです"
    );
    tokio::time::advance(Duration::from_millis(15)).await;
    wait_for_cycle(&state, cycles_before_case3 + 1).await;
    let frame = bcast_rx
        .try_recv()
        .expect("実際に人数が変わればデバウンス期限後に配信されるべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "online_users");
    assert_eq!(ev["count"], 2);

    state.trigger_shutdown();
    tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn online_users_broadcaster_only_updates_watch_when_count_unchanged() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    state.ws_user_counts.insert((0, 1), 1);
    let mut bcast_rx = state.broadcast_tx.subscribe();

    let task = tokio::spawn(run_online_users_broadcaster(
        Arc::clone(&state),
        Duration::from_millis(40),
    ));
    tokio::task::yield_now().await;

    let epoch_before = state.online_users_cache_epoch.load(Ordering::Acquire);

    let mut watch = state.online_users_watch.subscribe();
    // デバウンス窓内に user 1 が切断し user 2 が接続する（人数は 1 -> 1 で不変）
    state.ws_user_counts.remove(&(0, 1));
    state.ws_user_counts.insert((0, 2), 1);
    state.notify_online_users_changed();

    tokio::time::timeout(Duration::from_millis(400), watch.changed())
        .await.unwrap().unwrap();
    assert_eq!(watch.borrow().as_slice(), &[2]);
    assert!(matches!(bcast_rx.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty)));
    assert!(
        state.online_users_cache_epoch.load(Ordering::Acquire) > epoch_before,
        "メンバー入れ替わり時はオンラインユーザー一覧キャッシュも無効化されるべきです"
    );

    state.trigger_shutdown();
    tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn online_user_count_ignores_anon_and_deduplicates_multi_tab() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    assert_eq!(state.online_user_count(), 0);

    // 匿名接続は online_user_count に含まれない
    let mut anon_guard = reserve_connection(&state);
    assert!(anon_guard.try_acquire_anon_slot());
    anon_guard.mark_connected();
    assert_eq!(state.online_user_count(), 0);

    // 同一ユーザーの 2 接続（2 タブ）でもユニーク人数は 1 のまま
    let mut guard1 = reserve_connection(&state);
    assert!(guard1.try_reserve_user(7));
    guard1.mark_connected();
    guard1.mark_user_online();
    let mut guard2 = reserve_connection(&state);
    assert!(guard2.try_reserve_user(7));
    guard2.mark_connected();
    guard2.mark_user_online();
    assert_eq!(state.online_user_count(), 1);

    // 1 タブ目を閉じても 1 のまま維持され、切断時刻はまだ記録されない
    guard1.release_user_slot();
    drop(guard1);
    assert_eq!(state.online_user_count(), 1);
    assert!(
        state.pending_last_disconnected.get(&7).is_none(),
        "他タブが残っている間の切断では最終切断時刻を記録しないべきです"
    );

    // 2 タブ目を閉じると 0 に戻り、最終切断時刻が記録される
    guard2.release_user_slot();
    drop(guard2);
    assert_eq!(state.online_user_count(), 0);
    assert!(
        state.pending_last_disconnected.get(&7).is_some(),
        "最終タブ切断時には pending_last_disconnected に記録されるべきです"
    );

    drop(anon_guard);
    assert_eq!(state.online_user_count(), 0);
}

#[tokio::test]
async fn disconnect_recording_respects_flag_and_flush_preserves_newer_timestamps() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES \
         (11, 'u11', 'hash', 30, 0, ?), (12, 'u12', 'hash', 30, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    // オンライン確定前のスロット解除（TOCTOU セッション失効等）では記録しない
    let mut unrecorded_guard = reserve_connection(&state);
    assert!(unrecorded_guard.try_reserve_user(11));
    unrecorded_guard.mark_connected();
    unrecorded_guard.release_user_slot();
    drop(unrecorded_guard);
    assert!(state.pending_last_disconnected.get(&11).is_none());

    // より古い時刻では逆行上書きしない
    state.record_user_disconnected(12, 1, 0, 2000);
    state.record_user_disconnected(12, 1, 0, 1500);
    assert_eq!(state.pending_last_disconnected.get(&12).unwrap().2, 2000);

    let flushed = state.flush_pending_last_disconnected().await.unwrap();
    assert_eq!(flushed, 1);
    assert!(state.pending_last_disconnected.is_empty());

    let db_ts: Option<i64> =
        sqlx::query_scalar("SELECT last_disconnected_at FROM users WHERE id = 12")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(db_ts, Some(2000));

    // DB より古い時刻でのフラッシュは上書きしない
    state.record_user_disconnected(12, 1, 0, 1800);
    state.flush_pending_last_disconnected().await.unwrap();
    let db_ts_after: Option<i64> =
        sqlx::query_scalar("SELECT last_disconnected_at FROM users WHERE id = 12")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(db_ts_after, Some(2000));
}

#[tokio::test]
async fn stale_ws_disconnect_after_map_regeneration_does_not_overwrite_reused_user_id() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let now = Utc::now().to_rfc3339();

    // 旧世代 (season_id=1, map_gen=0) で接続中のユーザー id=1 が、マップ再生成 (map_gen=1) 後に切断・フラッシュされても新世代 id=1 を汚染しない
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'new_u1', 'hash', 30, 0, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let mut old_guard = reserve_connection(&state);
    assert!(old_guard.try_reserve_user(1));
    old_guard.mark_connected();
    old_guard.mark_user_online();

    // 切断開始後、世代と件数の一括照合に入る前で旧Guardを止める。
    let (ready, arrived) = std::sync::mpsc::channel();
    let (resume, gate) = std::sync::mpsc::channel();
    *state.before_disconnect_hook.lock() = Some(Box::new(move || {
        ready.send(()).unwrap();
        gate.recv().unwrap();
    }));
    let old = std::thread::spawn(move || drop(old_guard));
    arrived.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    // マップ再生成を模擬して世代を進める
    state.map_generation.fetch_add(1, Ordering::AcqRel);
    // 新世代で同ID=1 のアカウントが2タブで接続し、旧接続が未解放のまま1タブずつ離脱する
    let mut new_tab1 = reserve_connection(&state);
    assert!(new_tab1.try_reserve_user(1));
    new_tab1.mark_connected();
    new_tab1.mark_user_online();
    let mut new_tab2 = reserve_connection(&state);
    assert!(new_tab2.try_reserve_user(1));
    new_tab2.mark_connected();
    new_tab2.mark_user_online();
    assert_eq!(state.online_user_count(), 1);

    // 1タブ目が閉じても2タブ目が開いている間はオンライン扱いを維持する
    new_tab1.release_user_slot();
    drop(new_tab1);
    assert_eq!(state.online_user_count(), 1);
    assert!(state.pending_last_disconnected.is_empty());

    // 2タブ目が閉じると、旧接続が未解放でも新世代アカウントの最終切断が一度だけ記録される
    new_tab2.release_user_slot();
    drop(new_tab2);
    assert_eq!(state.online_user_count(), 0);
    let new_disc = state
        .pending_last_disconnected
        .get(&1)
        .map(|v| *v.value())
        .expect("新世代ユーザーの最終切断が記録されるべきです");
    assert_eq!(new_disc.1, 1);
    let epoch = state.online_users_cache_epoch.load(Ordering::Acquire);
    resume.send(()).unwrap();
    old.join().unwrap();
    assert_eq!(state.online_users_cache_epoch.load(Ordering::Acquire), epoch);
    state.record_user_disconnected(1, 1, 0, new_disc.2 + 100);
    assert_eq!(*state.pending_last_disconnected.get(&1).unwrap(), new_disc);
    assert_eq!(state.online_user_count(), 0);
    let flushed_new = state.flush_pending_last_disconnected().await.unwrap();
    assert_eq!(flushed_new, 1);
    let saved_new_ts: Option<i64> =
        sqlx::query_scalar("SELECT last_disconnected_at FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(saved_new_ts, Some(new_disc.2));

    // フラッシュ後も旧世代の記録は残らない。
    assert_eq!(state.online_user_count(), 0);
    assert!(
        state.pending_last_disconnected.is_empty(),
        "世代不一致となった WS 切断は pending_last_disconnected に再投入されないべきです"
    );

    state.record_user_disconnected(1, 1, 0, 9999);
    let flushed = state.flush_pending_last_disconnected().await.unwrap();
    assert_eq!(flushed, 0);
    assert!(state.pending_last_disconnected.is_empty());
    let db_ts: Option<i64> =
        sqlx::query_scalar("SELECT last_disconnected_at FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(
        db_ts, saved_new_ts,
        "新世代ユーザーの last_disconnected_at は旧世代の遅延解放で汚染されないべきです"
    );
}

#[tokio::test]
async fn online_users_broadcaster_exits_promptly_on_shutdown() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let task = tokio::spawn(run_online_users_broadcaster(
        Arc::clone(&state),
        Duration::from_secs(10),
    ));
    tokio::task::yield_now().await;

    // デバウンス待機中でもシャットダウン通知で即座に終了する
    state.ws_user_counts.insert((0, 1), 1);
    state.notify_online_users_changed();
    tokio::time::sleep(Duration::from_millis(10)).await;
    state.trigger_shutdown();

    tokio::time::timeout(Duration::from_millis(300), task)
        .await
        .expect("長いデバウンス中でもシャットダウン時は即座に終了するべきです")
        .unwrap();
}

#[tokio::test]
async fn try_resolve_session_and_action_distinguish_db_errors_from_revoked_sessions() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // DB 接続プール閉鎖後は try_resolve_active_user_session が None ではなく Err を返すこと
    state.pool.close().await;
    let res = state.try_resolve_active_user_session("uncached_tok").await;
    assert!(res.is_err(), "DB障害時はセッション不在(Ok(None))ではなくErrを返すべきです");

    let revoked = AtomicBool::new(false);
    let reply = super::super::action::process_cell_action_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 2,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        true,
        Some(super::super::action::ActionSessionContext {
            session_token: "uncached_tok",
            revoked_flag: &revoked,
            expected_season_id: 1,
            expected_map_generation: 0,
            known_faction_id: None,
            legacy_resync_close: None,
        }),
    )
    .await;
    assert_eq!(reply[1], STATUS_ERROR);
    let msg = std::str::from_utf8(&reply[8..]).unwrap_or("");
    assert!(
        msg.contains("一時的なエラー"),
        "DB障害時は強制ログアウト扱いではなく一時エラー文言を返すべき: got={}",
        msg
    );
}

#[tokio::test]
async fn invalidate_deleted_user_sessions_by_uid_suppresses_disconnect_recording() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let (tx1, _rx1) = mpsc::channel::<Bytes>(8);
    let (tx2, _rx2) = mpsc::channel::<Bytes>(8);
    let h1 = state.register_ws_user_sender_tracked(
        1,
        "tok_del_1".into(),
        i64::MAX,
        tx1,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );
    let h2 = state.register_ws_user_sender_tracked(
        2,
        "tok_keep_2".into(),
        i64::MAX,
        tx2,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        Arc::new(tokio::sync::Notify::new()),
    );

    let mut guard1 = reserve_connection(&state);
    assert!(guard1.try_reserve_user(1));
    guard1.mark_connected();
    guard1.mark_user_online();
    guard1.conn_id = Some(h1.conn_id);
    guard1.session_token = Some("tok_del_1".into());
    guard1.suppress_disconnect_record = Some(Arc::clone(&h1.suppress_disconnect_record));
    let mut guard2 = reserve_connection(&state);
    assert!(guard2.try_reserve_user(2));
    guard2.mark_connected();
    guard2.mark_user_online();
    guard2.conn_id = Some(h2.conn_id);
    guard2.session_token = Some("tok_keep_2".into());
    guard2.suppress_disconnect_record = Some(Arc::clone(&h2.suppress_disconnect_record));

    state.invalidate_deleted_user_sessions_by_uid(1);
    state.invalidate_user_sessions_by_uid(2);

    assert!(h1.revoked.load(Ordering::Acquire));
    assert!(h1.suppress_disconnect_record.load(Ordering::Acquire));
    assert!(h2.revoked.load(Ordering::Acquire));
    assert!(!h2.suppress_disconnect_record.load(Ordering::Acquire));

    guard1.release_user_slot();
    guard2.release_user_slot();
    drop(guard1);
    drop(guard2);

    assert!(
        state.pending_last_disconnected.get(&1).is_none(),
        "削除済みユーザーは WS 切断時に pending_last_disconnected へ再挿入されないべきです"
    );
    assert!(
        state.pending_last_disconnected.get(&2).is_some(),
        "通常のセッション失効では最終切断時刻が記録されるべきです"
    );
}

#[tokio::test]
async fn wait_for_user_ws_slots_released_waits_for_async_release() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    state.ws_user_slots.insert(501, 1);
    let st_bg = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        st_bg.ws_user_slots.remove(&501);
    });

    state
        .wait_for_user_ws_slots_released(&[501], std::time::Duration::from_millis(300))
        .await;
    assert!(!state.ws_user_slots.contains_key(&501));
}

#[tokio::test]
async fn commit_boundary_rejects_db_revoked_session_for_paint_zero_ap_and_recolor() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    // 勢力1の中核(10,10)と自領土(11,10)、包囲されている敵勢力2のマス(12,10),(12,11)を配置
    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].set_core(true);
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 5;

    let f1_cell = board.idx(11, 10);
    board.cells[f1_cell].faction_id = 1;
    board.cells[f1_cell].layers = 1;
    board.cells[f1_cell].color_id = 5;

    let f2_core = board.idx(50, 50);
    board.cells[f2_core].faction_id = 2;
    board.cells[f2_core].set_core(true);
    board.cells[f2_core].layers = 1;
    board.cells[f2_core].color_id = 10;

    let f2_enc1 = board.idx(12, 10);
    board.cells[f2_enc1].faction_id = 2;
    board.cells[f2_enc1].layers = 1;
    board.cells[f2_enc1].color_id = 10;

    let f2_enc2 = board.idx(12, 11);
    board.cells[f2_enc2].faction_id = 2;
    board.cells[f2_enc2].layers = 1;
    board.cells[f2_enc2].color_id = 10;
    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut cc = state.cost_config.write();
        cc.claim_cost = 1;
        cc.enemy_normal_multiplier = 1.0;
        cc.core_distance_rate = 0.0;
        cc.encirclement_attack_discount_pct = 50;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 1, 1, ?), (2, 'u2', 'h', 30, 2, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count, ever_had_territory, created_at) VALUES (1, 1, 'F1', 5, 1, 100, 2, 1, 1, ?), (2, 1, 'F2', 10, 2, 100, 3, 1, 1, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (1, 1, 0, ?), (2, 2, 0, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_wars (season_id, faction_a, faction_b, attacker_faction_id, started_at) VALUES (1, 1, 2, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();

    let token = "stale_cached_token_commit_boundary".to_string();
    let token_hash = crate::auth::hash_session_token(&token);
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)",
    )
    .bind(&token_hash)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session(token.clone(), 1, Utc::now().timestamp() + 3600);
    let revoked_flag = AtomicBool::new(false);
    let session_ctx = ActionSessionContext {
        session_token: &token,
        revoked_flag: &revoked_flag,
        expected_season_id: 1,
        expected_map_generation: state.map_generation.load(Ordering::Acquire),
        known_faction_id: None,
        legacy_resync_close: None,
    };

    // 先に有効セッションで1マス目(12,10)を塗り、AP 1→0・次回 0 AP ステップの状態を作る
    let mut batch_discount: Option<BatchEncirclementDiscountState> = None;
    let (r_setup, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        1,
        &mut batch_discount,
        Some(session_ctx),
    )
    .await;
    assert_eq!(r_setup[1], crate::protocol::STATUS_OK);
    assert_eq!(state.board.read().cells[f2_enc1].faction_id, 1);

    // DB からセッションだけ削除し、キャッシュには残した状態（キャッシュとDBの失効時差を再現）にする
    sqlx::query("DELETE FROM sessions WHERE token = ?")
        .bind(&token_hash)
        .execute(&state.pool)
        .await
        .unwrap();

    // 1) 0 AP 操作（バッチ包囲割引の 0 AP ステップ）: 確定境界で拒否される
    let (r_zero_ap, _) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 12,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        1,
        &mut batch_discount,
        Some(session_ctx),
    )
    .await;
    assert_eq!(r_zero_ap[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[f2_enc2].faction_id, 2);

    // 2) 色変更高速経路: 確定境界で拒否される
    let (r_recolor, _) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 20,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        Some(session_ctx),
    )
    .await;
    assert_eq!(r_recolor[1], STATUS_ERROR);
    assert_eq!(state.board.read().cells[f1_cell].color_id, 5);

    // 3) 通常塗り: AP を補充しても確定境界で拒否される
    sqlx::query("UPDATE users SET ap = 10 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let (r_paint, _) = process_cell_action_batch_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 11,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None, expected_faction_id: None, condition: None,
        },
        false,
        Some(session_ctx),
    )
    .await;
    assert_eq!(r_paint[1], STATUS_ERROR);
    let idx_empty = state.board.read().idx(11, 11);
    assert_eq!(state.board.read().cells[idx_empty].faction_id, 0);
}

#[tokio::test]
async fn commit_boundary_rejects_paint_and_recolor_after_freeze_during_write_lock_wait() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let f1_core = board.idx(10, 10);
    board.cells[f1_core].faction_id = 1;
    board.cells[f1_core].set_core(true);
    board.cells[f1_core].layers = 1;
    board.cells[f1_core].color_id = 5;

    let f1_cell = board.idx(11, 10);
    board.cells[f1_cell].faction_id = 1;
    board.cells[f1_cell].layers = 1;
    board.cells[f1_cell].color_id = 5;

    {
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        crate::db::persist_board_in_tx(&mut tx, 1, &params, &board)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = crate::db::now_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'freeze_u1', 'h', 20, 1, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory) VALUES (1, 1, 'FreezeF1', 5, 1, ?, 2, 1, 1)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let token = "freeze_boundary_token".to_string();
    let token_hash = crate::auth::hash_session_token(&token);
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)",
    )
    .bind(&token_hash)
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session(token.clone(), 1, Utc::now().timestamp() + 3600);

    // 1) 手動塗り: SQLite 書き込みロック待ち中に凍結へ切り替わったら AP・盤面・ログを変更せず拒否する
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = token.clone();
        let handle = tokio::spawn(async move {
            let revoked = AtomicBool::new(false);
            let ctx = ActionSessionContext {
                session_token: &tok,
                revoked_flag: &revoked,
                expected_season_id: 1,
                expected_map_generation: st.map_generation.load(Ordering::Acquire),
                known_faction_id: None,
                legacy_resync_close: None,
            };
            process_cell_action_batch_inner(
                &st,
                "127.0.0.1",
                1,
                ClientActionMsg {
                    x: 11,
                    y: 11,
                    mode: ActionMode::Paint,
                    color_id: 5,
                    confirm_war: None, expected_faction_id: None, condition: None,
                },
                false,
                Some(ctx),
            )
            .await
            .0
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);

        let reply = handle.await.unwrap();
        assert_eq!(reply[1], STATUS_ERROR);
        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(ap, 20);
        let idx_empty = state.board.read().idx(11, 11);
        assert_eq!(state.board.read().cells[idx_empty].faction_id, 0);
        let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(log_cnt, 0);
    }

    // 2) 再着色: SQLite 書き込みロック待ち中に凍結へ切り替わったら盤面・ログを変更せず拒否する
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let hold_tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        let st = Arc::clone(&state);
        let tok = token.clone();
        let handle = tokio::spawn(async move {
            let revoked = AtomicBool::new(false);
            let ctx = ActionSessionContext {
                session_token: &tok,
                revoked_flag: &revoked,
                expected_season_id: 1,
                expected_map_generation: st.map_generation.load(Ordering::Acquire),
                known_faction_id: None,
                legacy_resync_close: None,
            };
            process_cell_action_batch_inner(
                &st,
                "127.0.0.1",
                1,
                ClientActionMsg {
                    x: 11,
                    y: 10,
                    mode: ActionMode::Recolor,
                    color_id: 20,
                    confirm_war: None, expected_faction_id: None, condition: None,
                },
                false,
                Some(ctx),
            )
            .await
            .0
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *state.phase_override.write() = Some(SeasonPhase::Frozen);
        drop(hold_tx);

        let reply = handle.await.unwrap();
        assert_eq!(reply[1], STATUS_ERROR);
        assert_eq!(state.board.read().cells[f1_cell].color_id, 5);
        let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(log_cnt, 0);
    }
}

#[tokio::test]
async fn annex_faction_change_rejects_inflight_normal_batch_recolor_and_resyncs_legacy_client() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);

    let idx_f1 = board.idx(10, 10);
    board.cells[idx_f1].faction_id = 1;
    board.cells[idx_f1].color_id = 5;
    board.cells[idx_f1].layers = 1;
    board.cells[idx_f1].set_core(true);

    let idx_f2 = board.idx(20, 20);
    board.cells[idx_f2].faction_id = 2;
    board.cells[idx_f2].color_id = 9;
    board.cells[idx_f2].layers = 1;
    board.cells[idx_f2].set_core(true);

    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let now = Utc::now().to_rfc3339();
    for (fid, name, color) in [(1i64, "OldF", 5i64), (2i64, "NewF", 9i64)] {
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at, territory_count, core_count, ever_had_territory, allow_member_recolor) VALUES (?, 1, ?, ?, ?, ?, 1, 1, 1, 1)",
        )
        .bind(fid)
        .bind(name)
        .bind(color)
        .bind(fid)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 1, 50, ?)",
    )
    .bind(&now)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let token = "tok_annex_race".to_string();
    let token_hash = crate::auth::hash_session_token(&token);
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, unixepoch() + 3600)")
        .bind(&token_hash)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();
    state.cache_user_session(token.clone(), 1, Utc::now().timestamp() + 3600);

    let (tx_u1, mut rx_u1) = mpsc::channel(16);
    state.register_ws_user_sender(1, token.clone(), tx_u1);
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();

    // 全領土割譲（併合）で勢力1→勢力2へ所属変更し、旧領土(10,10)も勢力2へ移る
    {
        let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
        crate::db::annex_faction_in_tx(&mut tx, 1, 1, 2).await.unwrap();
        tx.commit().await.unwrap();
    }
    {
        let mut b = state.board.write();
        b.cells[idx_f1].faction_id = 2;
        b.cells[idx_f1].color_id = 9;
    }

    let revoked = AtomicBool::new(false);
    let known_fid = std::sync::atomic::AtomicU16::new(1);
    let legacy_close = AtomicBool::new(false);
    let ctx = ActionSessionContext {
        session_token: &token,
        revoked_flag: &revoked,
        expected_season_id: 1,
        expected_map_generation: state.map_generation.load(Ordering::Acquire),
        known_faction_id: Some(&known_fid),
        legacy_resync_close: Some(&legacy_close),
    };

    // 1) 新クライアント: 通常塗り (expected_faction_id=Some(1)) が拒否され AP・ログ・セル差分なし
    let r_paint = process_cell_action_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: Some(1), condition: None,
        },
        false,
        Some(ctx),
    )
    .await;
    assert_eq!(r_paint[1], STATUS_ERROR);

    // 2) 新クライアント: 一括塗り (expected_faction_id=Some(1)) も拒否
    let mut disc: Option<BatchEncirclementDiscountState> = None;
    let (r_batch, deferred) = process_cell_action_batch_with_discount(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: Some(1), condition: None,
        },
        false,
        1,
        &mut disc,
        Some(ctx),
    )
    .await;
    assert_eq!(r_batch[1], STATUS_ERROR);
    assert!(deferred.is_none());

    // 3) 新クライアント: 色変更 (expected_faction_id=Some(1)) も拒否
    let r_recolor = process_cell_action_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 10,
            y: 10,
            mode: ActionMode::Recolor,
            color_id: 15,
            confirm_war: None,
            expected_faction_id: Some(1), condition: None,
        },
        false,
        Some(ctx),
    )
    .await;
    assert_eq!(r_recolor[1], STATUS_ERROR);
    assert!(!legacy_close.load(Ordering::Acquire));

    // 4) 旧クライアント (expected_faction_id=None): 接続時所属(1)と現在所属(2)の不一致を検知し
    //    拒否 + metadata_resync_required 送信 + 再接続フラグを立てる
    let r_legacy = process_cell_action_inner(
        &state,
        "127.0.0.1",
        1,
        ClientActionMsg {
            x: 11,
            y: 10,
            mode: ActionMode::Paint,
            color_id: 5,
            confirm_war: None,
            expected_faction_id: None, condition: None,
        },
        false,
        Some(ctx),
    )
    .await;
    assert_eq!(r_legacy[1], STATUS_ERROR);
    assert!(legacy_close.load(Ordering::Acquire));
    let ev_frame = rx_u1.try_recv().expect("旧クライアントへ metadata_resync_required が届くべき");
    let ev: serde_json::Value = serde_json::from_slice(&ev_frame[1..]).unwrap();
    assert_eq!(ev["type"], "metadata_resync_required");

    // すべての拒否ケースで AP・ログ・セル差分が一切変更されていないこと
    let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap, 50);
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(log_cnt, 0);
    assert_eq!(state.board.read().cells[state.board.read().idx(11, 10)].faction_id, 0);
    assert_eq!(state.board.read().cells[idx_f1].color_id, 9);
    assert!(bcast_diff_rx.try_recv().is_err());
}

#[tokio::test]
async fn register_and_verify_ws_sender_aborts_and_releases_on_db_error_without_revoking() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let tok = "tok_reverify_db_err".to_string();
    let exp = Utc::now().timestamp() + 3600;
    let last_checked_epoch = state.current_session_cache_epoch();
    // 登録直前のセッションキャッシュ無効化競合を再現する
    state.invalidate_all_user_sessions();
    // 再検証で DB エラーになるようプールを閉じる
    state.pool.close().await;

    let mut guard = reserve_connection(&state);
    state.ws_ip_counts.insert(guard.ip.clone(), 1);
    guard.ip_counted = true;
    assert!(guard.try_reserve_user(1));
    guard.mark_connected();

    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(8);
    let (reply_tx, mut reply_rx) = mpsc::channel::<Bytes>(8);
    let direct_overflowed = Arc::new(AtomicBool::new(false));
    let direct_overflow_notify = Arc::new(tokio::sync::Notify::new());
    let mut session_token = Some(tok.clone());
    let mut active_user_id = Some(1);

    let outcome = register_and_verify_ws_sender(
        &state,
        &mut guard,
        &mut session_token,
        &mut active_user_id,
        1,
        tok,
        exp,
        last_checked_epoch,
        direct_tx,
        &mut direct_rx,
        &direct_overflowed,
        &direct_overflow_notify,
        &reply_tx,
    )
    .await;

    assert!(
        matches!(outcome, WsSenderVerifyOutcome::Abort),
        "DB障害時は認証済みとして継続せず初期化を中止するべき"
    );
    assert!(
        !state.ws_user_senders.contains_key(&1),
        "認証未確認のWSを個別通知の送信先に残してはいけない"
    );
    assert!(
        state.ws_user_slots.is_empty(),
        "初期化中止時にユーザー接続枠を解放するべき"
    );
    assert!(
        reply_rx.try_recv().is_err(),
        "DB障害時は session_revoked も ws_session_ready も送ってはいけない"
    );
    assert!(session_token.is_none());
    assert!(active_user_id.is_none());

    drop(guard);
    assert_eq!(state.ws_total_slots.load(Ordering::Acquire), 0);
    assert!(state.ws_ip_counts.is_empty());
    assert_eq!(state.online_count.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn register_and_verify_ws_sender_revokes_without_ready_when_session_invalidated() {
    assert_ws_registration_revoked(Utc::now().timestamp() + 3600, true).await;
}

#[test]
fn ws_session_check_uses_earlier_of_expiry_and_periodic_check() {
    let now = chrono::DateTime::from_timestamp(100, 750_000_000).unwrap();
    assert_eq!(session_check_delay(Some(140), now), Duration::from_secs(30));
    assert_eq!(session_check_delay(Some(101), now), Duration::from_millis(250));
    assert_eq!(session_check_delay(Some(100), now), Duration::ZERO);
}

#[tokio::test]
async fn ws_registration_rejects_expiry_during_setup_without_epoch_change() {
    // ハンドシェイク後の初期情報取得中に期限の秒に達しても、キャッシュ世代は変わらない。
    assert_ws_registration_revoked(Utc::now().timestamp(), false).await;
}

async fn assert_ws_registration_revoked(exp: i64, change_epoch: bool) {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let tok = "tok_reverify_revoked".to_string();
    let last_checked_epoch = state.current_session_cache_epoch();
    if change_epoch {
        state.invalidate_all_user_sessions();
    }

    let mut guard = reserve_connection(&state);
    assert!(guard.try_reserve_user(1));
    guard.mark_connected();

    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(8);
    let (reply_tx, mut reply_rx) = mpsc::channel::<Bytes>(8);
    let direct_overflowed = Arc::new(AtomicBool::new(false));
    let direct_overflow_notify = Arc::new(tokio::sync::Notify::new());
    let mut session_token = Some(tok.clone());
    let mut active_user_id = Some(1);

    let outcome = register_and_verify_ws_sender(
        &state,
        &mut guard,
        &mut session_token,
        &mut active_user_id,
        1,
        tok,
        exp,
        last_checked_epoch,
        direct_tx,
        &mut direct_rx,
        &direct_overflowed,
        &direct_overflow_notify,
        &reply_tx,
    )
    .await;

    assert!(matches!(outcome, WsSenderVerifyOutcome::Revoked));
    assert!(session_token.is_none());
    assert!(active_user_id.is_none());
    assert!(state.ws_token_index.is_empty());
    assert!(!state.ws_user_senders.contains_key(&1));
    assert!(state.ws_user_slots.is_empty());
    assert!(guard.anon_counted);
    let frame = reply_rx.try_recv().expect("session_revoked が届くべき");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "session_revoked");
    assert!(
        reply_rx.try_recv().is_err(),
        "失効時に ws_session_ready が混入してはいけない"
    );
}

#[tokio::test]
async fn register_and_verify_ws_sender_emits_user_and_logout_id_in_ws_session_ready() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let tok = "tok_ws_ready_identity".to_string();
    let exp = Utc::now().timestamp() + 3600;
    let last_checked_epoch = state.current_session_cache_epoch();

    let mut guard = reserve_connection(&state);
    assert!(guard.try_reserve_user(7));
    guard.mark_connected();

    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(8);
    let (reply_tx, mut reply_rx) = mpsc::channel::<Bytes>(8);
    let direct_overflowed = Arc::new(AtomicBool::new(false));
    let direct_overflow_notify = Arc::new(tokio::sync::Notify::new());
    let mut session_token = Some(tok.clone());
    let mut active_user_id = Some(7);

    let outcome = register_and_verify_ws_sender(
        &state,
        &mut guard,
        &mut session_token,
        &mut active_user_id,
        7,
        tok.clone(),
        exp,
        last_checked_epoch,
        direct_tx,
        &mut direct_rx,
        &direct_overflowed,
        &direct_overflow_notify,
        &reply_tx,
    )
    .await;

    let WsSenderVerifyOutcome::Authenticated(handle) = outcome else {
        panic!("認証済み接続として確立されるべき");
    };
    let frame = reply_rx.try_recv().expect("ws_session_ready が届くべき");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "ws_session_ready");
    assert_eq!(ev["conn_id"], handle.conn_id);
    assert_eq!(ev["user_id"], 7);
    assert_eq!(
        ev["logout_id"],
        crate::auth::hash_session_token(&format!("logout:{tok}"))
    );
}

#[tokio::test]
async fn other_tab_ap_sync_notifies_only_other_conns_of_same_user_and_coalesces() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let (tx_a, mut rx_a) = tokio::sync::mpsc::channel(8);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::channel(8);
    let (tx_other, mut rx_other) = tokio::sync::mpsc::channel(8);
    let conn_a = state.register_ws_user_sender(1, "tok_a".to_string(), tx_a);
    let _conn_b = state.register_ws_user_sender(1, "tok_b".to_string(), tx_b);
    let _conn_other = state.register_ws_user_sender(2, "tok_c".to_string(), tx_other);

    let mut coalescer = crate::ws::connection::OtherTabApSyncCoalescer::default();

    // 1) 通常塗り1回目: A(操作元)以外の同一ユーザー接続 B にのみ即時配信され、A や他ユーザーには届かない
    let reply1 = crate::protocol::encode_action_result(crate::protocol::STATUS_OK, 49, 0, 1, "");
    coalescer.on_action_reply(&state, 1, Some(conn_a), &reply1);

    assert!(rx_a.try_recv().is_err(), "操作元接続 A へ重複通知してはなりません");
    assert!(rx_other.try_recv().is_err(), "他ユーザーへ AP 情報が届いてはなりません");
    let frame1 = rx_b.try_recv().expect("別タブ B へ即座に ap_synced が届くべきです");
    let ev1: serde_json::Value = serde_json::from_slice(&frame1[1..]).unwrap();
    assert_eq!(ev1["type"], "ap_synced");
    assert_eq!(ev1["ap"], 49);
    let ver1 = ev1["ap_version"].as_u64().unwrap();
    assert!(ver1 >= 1);

    // 2) 連続操作は集約され、期限到達またはフラッシュ時に最新残高1件だけ配信される
    let reply2 = crate::protocol::encode_action_result(crate::protocol::STATUS_OK, 48, 0, 1, "");
    let reply3 = crate::protocol::encode_action_result(crate::protocol::STATUS_OK, 47, 0, 1, "");
    coalescer.on_action_reply(&state, 1, Some(conn_a), &reply2);
    coalescer.on_action_reply(&state, 1, Some(conn_a), &reply3);
    assert!(rx_b.try_recv().is_err(), "集約窓内の連続操作は即時多重送信しないべきです");

    let deadline = coalescer.next_deadline().expect("集約タイマーが設定されているべきです");
    coalescer.flush_if_due(&state, Some(conn_a), deadline);
    let frame2 = rx_b.try_recv().expect("集約後に最新残高が1件届くべきです");
    let ev2: serde_json::Value = serde_json::from_slice(&frame2[1..]).unwrap();
    assert_eq!(ev2["type"], "ap_synced");
    assert_eq!(ev2["ap"], 47);
    assert!(ev2["ap_version"].as_u64().unwrap() > ver1);
    assert!(rx_b.try_recv().is_err());
    assert!(rx_other.try_recv().is_err());
}

#[tokio::test]
async fn other_tab_ap_sync_preserves_commit_version_order_when_replies_arrive_out_of_order() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let (tx_a, _rx_a) = tokio::sync::mpsc::channel(8);
    let (tx_b, mut rx_b) = tokio::sync::mpsc::channel(8);
    let conn_a = state.register_ws_user_sender(1, "tok_a".to_string(), tx_a);
    let _conn_b = state.register_ws_user_sender(1, "tok_b".to_string(), tx_b);

    // 確定順は A(v1, ap=49) -> B(v2, ap=48) だが、Aが通知永続化待ちで遅れ B -> A の順に到達した状況を再現
    let reply_a_older =
        crate::protocol::encode_action_result_with_ap_version(crate::protocol::STATUS_OK, 49, 0, 1, "", 1);
    let reply_b_newer =
        crate::protocol::encode_action_result_with_ap_version(crate::protocol::STATUS_OK, 48, 0, 1, "", 2);
    assert_eq!(crate::protocol::decode_action_result_ap_version(&reply_a_older), Some(1));
    assert_eq!(crate::protocol::decode_action_result_ap_version(&reply_b_newer), Some(2));

    let mut coalescer = crate::ws::connection::OtherTabApSyncCoalescer::default();
    coalescer.on_action_reply(&state, 1, Some(conn_a), &reply_b_newer);
    coalescer.on_action_reply(&state, 1, Some(conn_a), &reply_a_older);
    coalescer.flush_now(&state, Some(conn_a));

    let frame = rx_b.try_recv().expect("新しい確定版 B が配信されるべきです");
    let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(ev["type"], "ap_synced");
    assert_eq!(ev["ap"], 48);
    assert_eq!(ev["ap_version"], 2);
    assert!(
        rx_b.try_recv().is_err(),
        "確定版が古い遅延応答 A(v1, ap=49) で新しい AP(48) を上書き配信してはなりません"
    );
}

#[tokio::test]
async fn read_consistent_user_init_sees_ap_spent_before_registration() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u1', 'h', 100, 0, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 初回読取相当: AP=100, ver=0
    let (before_ap, _, before_ver) =
        crate::ws::connection::read_consistent_user_init(&state, 1).await;
    assert_eq!(before_ap, 100);
    assert_eq!(before_ver, 0);

    // 登録前に別タブで通常のAP消費が確定（100 -> 90, Tickなし）
    sqlx::query("UPDATE users SET ap = 90 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let committed_ver = state.user_ap_sync_seq.fetch_add(1, Ordering::AcqRel) + 1;

    // 新接続の個別通知登録後に一貫読み取りすれば 90 と確定版が取得できる
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let _conn = state.register_ws_user_sender(1, "tok_new".to_string(), tx);
    let (after_ap, _, after_ver) =
        crate::ws::connection::read_consistent_user_init(&state, 1).await;
    assert_eq!(after_ap, 90);
    assert_eq!(after_ver, committed_ver);
}

#[tokio::test]
async fn read_consistent_user_init_skips_mutex_on_other_user_update_and_rechecks_on_self_or_global() {
    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES
         (1, 'u1', 'h', 100, 0, '2026'),
         (2, 'u2', 'h', 50, 0, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 1) A の初期読取中に B だけ更新: SQL 1回・全体排他 0回、A のAP・版は整合
    let (ap, _, ver, sql_cnt, lock_cnt) =
        crate::ws::connection::read_consistent_user_init_inner(&state, 1, || async {
            sqlx::query("UPDATE users SET ap = 40 WHERE id = 2")
                .execute(&state.pool)
                .await
                .unwrap();
            state.next_user_ap_version(2);
        })
        .await;
    assert_eq!(ap, 100);
    assert_eq!(ver, 0);
    assert_eq!(sql_cnt, 1);
    assert_eq!(lock_cnt, 0);

    // 2) A の初期読取中に A を更新: SQL 2回・全体排他 1回、最新 AP・版を返す
    let mut self_ver = 0;
    let (ap, _, ver, sql_cnt, lock_cnt) =
        crate::ws::connection::read_consistent_user_init_inner(&state, 1, || async {
            sqlx::query("UPDATE users SET ap = 85 WHERE id = 1")
                .execute(&state.pool)
                .await
                .unwrap();
            self_ver = state.next_user_ap_version(1);
        })
        .await;
    assert_eq!(ap, 85);
    assert_eq!(ver, self_ver);
    assert_eq!(sql_cnt, 2);
    assert_eq!(lock_cnt, 1);

    // 3) A の初期読取中に全員向け Tick 更新: SQL 2回・全体排他 1回、最新 AP・版を返す
    let mut tick_ver = 0;
    let (ap, _, ver, sql_cnt, lock_cnt) =
        crate::ws::connection::read_consistent_user_init_inner(&state, 1, || async {
            sqlx::query("UPDATE users SET ap = 95 WHERE id = 1")
                .execute(&state.pool)
                .await
                .unwrap();
            tick_ver = state.next_global_ap_version();
        })
        .await;
    assert_eq!(ap, 95);
    assert_eq!(ver, tick_ver);
    assert_eq!(sql_cnt, 2);
    assert_eq!(lock_cnt, 1);
}

#[tokio::test]
async fn admin_ap_cap_decrease_advances_global_ap_version_for_ws_init_and_event() {
    use crate::api::{admin_update_ap_config, AdminConfigUpdate};
    use crate::protocol::OP_SERVER_EVENT_JSON;
    use crate::state::ApConfig;
    use axum::extract::{ConnectInfo, State};
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::Json;
    use std::net::SocketAddr;

    let pool = init_memory_db().await.unwrap();
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(
        test_config(),
        pool,
        board,
        MapGenParams::default_with_seed(1),
        1,
    ));
    let mut init_ap = state.current_ap_config();
    init_ap.max_ap = 1000;
    *state.ap_config.write() = init_ap;
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES
         (1, 'u1', 'h', 900, 0, '2026')",
    )
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO admin_sessions (token, admin_id, created_at, expires_at_unix)
         VALUES (?, 'admin', '2026-01-01T00:00:00Z', 4102444800)",
    )
    .bind(crate::auth::hash_session_token("adm_tok_cap"))
    .execute(&state.pool)
    .await
    .unwrap();

    let mut ev_rx = state.broadcast_tx.subscribe();
    let addr: SocketAddr = "127.0.0.1:22345".parse().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-admin-token", HeaderValue::from_static("adm_tok_cap"));

    // 初回WS読取(900)の直後に管理者が max_ap を 1000 -> 500 へ切下げ
    let state_for_admin = Arc::clone(&state);
    let headers_for_admin = headers.clone();
    let (ap, _, ver, sql_cnt, lock_cnt) =
        crate::ws::connection::read_consistent_user_init_inner(&state, 1, move || async move {
            let mut next_cfg = state_for_admin.current_ap_config();
            next_cfg.max_ap = 500;
            let resp = admin_update_ap_config(
                ConnectInfo(addr),
                State(state_for_admin),
                headers_for_admin,
                Json(AdminConfigUpdate {
                    config: next_cfg,
                    patch: None,
                }),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
        })
        .await;

    assert_eq!(ap, 500);
    assert!(ver > 0, "上限切下げで ap_version が進むこと");
    assert_eq!(sql_cnt, 2);
    assert_eq!(lock_cnt, 1);

    let mut saw_ap_cfg_ver = None;
    while let Ok(frame) = ev_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "ap_config_updated" {
                saw_ap_cfg_ver = ev.get("ap_version").and_then(|v| v.as_u64());
            }
        }
    }
    assert_eq!(saw_ap_cfg_ver, Some(ver));

    // 対照: max_ap を下げない更新（例: refill_min のみ変更）では ap_version を付与せず超過残高をクランプしない
    sqlx::query("UPDATE users SET ap = 700 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();
    let mut non_clamp_cfg: ApConfig = state.current_ap_config();
    non_clamp_cfg.refill_min = non_clamp_cfg.refill_min.saturating_add(1).min(non_clamp_cfg.refill_max);
    let resp2 = admin_update_ap_config(
        ConnectInfo(addr),
        State(Arc::clone(&state)),
        headers,
        Json(AdminConfigUpdate {
            config: non_clamp_cfg,
            patch: None,
        }),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let ap_after_non_clamp: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_non_clamp, 700);
    let mut saw_second_ver: Option<u64> = None;
    while let Ok(frame) = ev_rx.try_recv() {
        if frame.first() == Some(&OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "ap_config_updated" {
                saw_second_ver = ev.get("ap_version").and_then(|v| v.as_u64());
            }
        }
    }
    assert_eq!(saw_second_ver, None);
}

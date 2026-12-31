use super::super::connection::*;
use super::helpers::*;
use crate::board::Board;
use crate::db::init_memory_db;
use crate::map_gen::MapGenParams;
use crate::protocol::{OP_CLIENT_BATCH_ACTION, OP_CLIENT_BATCH_END, OP_CLIENT_PING, OP_SERVER_PONG, STATUS_OK};
use crate::season::SeasonPhase;
use crate::state::AppState;
use chrono::Utc;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// Cargo 依存を増やさず実 TCP 上で /ws ハンドシェイク・バイナリ/テキスト送受信を検証する最小 RFC 6455 テストクライアント
pub(super) struct TestWsClient {
    stream: tokio::net::TcpStream,
}

impl TestWsClient {
    pub(super) async fn connect(addr: SocketAddr, cookie: Option<&str>) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .expect("WS テストサーバーへの TCP 接続に失敗");
        let mut req = format!(
            "GET /ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nOrigin: http://{addr}\r\n"
        );
        if let Some(c) = cookie {
            req.push_str(&format!("Cookie: {c}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();

        // レスポンスフレーム先頭まで読み進めないよう \r\n\r\n 終端まで 1 バイトずつ読み取る
        let mut hdr_buf = Vec::with_capacity(256);
        while !hdr_buf.ends_with(b"\r\n\r\n") {
            let b = stream.read_u8().await.expect("WS ハンドシェイク応答途切れ");
            hdr_buf.push(b);
            assert!(hdr_buf.len() < 8192, "WS ハンドシェイクヘッダが長すぎます");
        }
        let hdr_str = String::from_utf8_lossy(&hdr_buf);
        assert!(
            hdr_str.contains("101 Switching Protocols"),
            "WS 101 応答が期待されますが受信内容: {hdr_str}"
        );
        Self { stream }
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        use tokio::io::AsyncWriteExt;

        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).await.unwrap();
    }

    pub(super) async fn send_binary(&mut self, payload: &[u8]) {
        self.send_frame(0x02, payload).await;
    }

    async fn recv_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        use tokio::io::AsyncReadExt;

        loop {
            let b0 = match self.stream.read_u8().await {
                Ok(v) => v,
                Err(_) => return None,
            };
            let b1 = self.stream.read_u8().await.ok()?;
            let opcode = b0 & 0x0f;
            let masked = (b1 & 0x80) != 0;
            let len7 = b1 & 0x7f;
            let len: usize = match len7 {
                126 => self.stream.read_u16().await.ok()? as usize,
                127 => self.stream.read_u64().await.ok()? as usize,
                n => n as usize,
            };
            let mask_key = if masked {
                let mut m = [0u8; 4];
                self.stream.read_exact(&mut m).await.ok()?;
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len];
            self.stream.read_exact(&mut payload).await.ok()?;
            if let Some(m) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            if opcode == 0x09 {
                // RFC 6455 Ping 受信時は Pong を自動応答して次のフレームを読む
                self.send_frame(0x0A, &payload).await;
                continue;
            }
            if opcode == 0x08 {
                return None;
            }
            return Some((opcode, payload));
        }
    }

    async fn assert_tick_sync(&mut self, expected_ap: u32) {
        let current = self
            .recv_binary_matching(Duration::from_secs(3), |b| b.first() == Some(&0x86))
            .await;
        assert_eq!(current.len(), 26);
        let wire_ap = u32::from_le_bytes(current[6..10].try_into().unwrap());
        if wire_ap == crate::protocol::AP_UNCHANGED {
            let ap_ev = self
                .recv_binary_matching(Duration::from_secs(3), |b| {
                    b.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON)
                        && serde_json::from_slice::<serde_json::Value>(&b[1..])
                            .ok()
                            .is_some_and(|v| v["type"] == "ap_synced")
                })
                .await;
            let v: serde_json::Value = serde_json::from_slice(&ap_ev[1..]).unwrap();
            assert_eq!(v["ap"].as_u64(), Some(expected_ap as u64));
            assert!(v["ap_version"].is_u64());
        } else {
            assert_eq!(wire_ap, expected_ap);
        }
    }

    pub(super) async fn recv_binary_matching(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&[u8]) -> bool,
    ) -> Vec<u8> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!rem.is_zero(), "期待する WS フレームの受信がタイムアウトしました");
            let frame = tokio::time::timeout(rem, self.recv_frame())
                .await
                .expect("WS フレーム待機がタイムアウトしました")
                .expect("期待フレーム受信前に WS 接続が切断されました");
            if frame.0 == 0x02 && pred(&frame.1) {
                return frame.1;
            }
        }
    }
}

#[tokio::test]
async fn real_tcp_ws_e2e_handles_ping_batch_paint_and_session_revocation() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let exp_dt = now + chrono::Duration::hours(1);
    let exp_unix = exp_dt.timestamp();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'ws_e2e_u1', 'h', 30, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'WsE2EFaction', 5, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let token = "ws_e2e_valid_token_001".to_string();
    let token_hash = crate::auth::hash_session_token(&token);
    sqlx::query(
        "INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)",
    )
    .bind(&token_hash)
    .bind(&now_str)
    .bind(exp_unix)
    .execute(&state.pool)
    .await
    .unwrap();
    state.cache_user_session(token.clone(), 1, exp_unix);

    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let mut client =
        TestWsClient::connect(addr, Some(&format!("seiryokuzu_session={token}"))).await;

    // 初回同期と通常配信の両方で AP を確認する。
    client.assert_tick_sync(30).await;
    state.broadcast_tick_sync(SeasonPhase::Active, 100_000, 95_000, 1_700_000_000, 3);
    client.assert_tick_sync(95_000).await;

    // 1) OP_CLIENT_PING -> OP_SERVER_PONG 往復
    client.send_binary(&[OP_CLIENT_PING]).await;
    let pong = client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            b.first() == Some(&OP_SERVER_PONG)
        })
        .await;
    assert_eq!(pong[0], OP_SERVER_PONG);

    // 2) OP_CLIENT_BATCH_ACTION * 2 + OP_CLIENT_BATCH_END -> ACTION_RESULT + CELL_DIFF + 盤面反映
    let batch_id = 42u32.to_le_bytes();
    for x in [10u16, 11u16] {
        let mut msg = Vec::with_capacity(12);
        msg.push(OP_CLIENT_BATCH_ACTION);
        msg.extend_from_slice(&x.to_le_bytes());
        msg.extend_from_slice(&10u16.to_le_bytes());
        msg.push(0); // ActionMode::Paint
        msg.push(5); // color_id
        msg.push(0); // confirm_war = false
        msg.extend_from_slice(&batch_id);
        client.send_binary(&msg).await;
    }
    let mut end_msg = Vec::with_capacity(5);
    end_msg.push(OP_CLIENT_BATCH_END);
    end_msg.extend_from_slice(&batch_id);
    client.send_binary(&end_msg).await;

    let mut ok_results = 0usize;
    let mut saw_x10_diff = false;
    let mut saw_x11_diff = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while ok_results < 2 || !saw_x10_diff || !saw_x11_diff {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "バッチ結果または差分フレームの受信がタイムアウトしました");
        let frame = tokio::time::timeout(rem, client.recv_frame())
            .await
            .expect("WS フレーム受信タイムアウト")
            .expect("バッチ処理中に WS が切断されました");
        if frame.0 != 0x02 {
            continue;
        }
        if frame.1.first() == Some(&crate::protocol::OP_SERVER_ACTION_RESULT) {
            assert_eq!(frame.1[1], STATUS_OK);
            ok_results += 1;
        } else if frame.1.first() == Some(&crate::protocol::OP_SERVER_CELL_DIFF)
            && frame.1.len() >= 13
        {
            let cnt = u32::from_le_bytes(frame.1[9..13].try_into().unwrap()) as usize;
            for i in 0..cnt {
                let off = 13 + i * 12;
                if off + 12 > frame.1.len() {
                    break;
                }
                let cx = u16::from_le_bytes([frame.1[off], frame.1[off + 1]]);
                let cy = u16::from_le_bytes([frame.1[off + 2], frame.1[off + 3]]);
                if cx == 10 && cy == 10 {
                    saw_x10_diff = true;
                }
                if cx == 11 && cy == 10 {
                    saw_x11_diff = true;
                }
            }
        }
    }
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, 1);
        assert_eq!(b.cells[b.idx(11, 10)].faction_id, 1);
    }

    // 3) セッション失効時に session_revoked イベントが届くこと
    // 同じ実行スレッドで await を挟まずに積み、送信タスクが再開する前に失効させる。
    let private = crate::protocol::encode_event_json(r#"{"type":"queued_private"}"#);
    assert_eq!(state.send_event_to_user(1, private.clone()), 1);
    state.invalidate_user_session(&token);
    let revoked_frame = client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            assert_ne!(b, private.as_slice());
            b.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON)
                && std::str::from_utf8(&b[1..])
                    .map(|s| s.contains("\"session_revoked\""))
                    .unwrap_or(false)
        })
        .await;
    let ev: serde_json::Value = serde_json::from_slice(&revoked_frame[1..]).unwrap();
    assert_eq!(ev["type"], "session_revoked");
    let public = crate::protocol::encode_event_json(r#"{"type":"public_barrier"}"#);
    state.broadcast_event_frame(public.clone());
    client.recv_binary_matching(Duration::from_secs(3), |b| {
        assert_ne!(b, private.as_slice());
        b == public.as_slice()
    }).await;

    server_task.abort();
}

#[tokio::test]
async fn real_tcp_ws_e2e_disconnects_after_invalid_frames_despite_unmatched_batch_end() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));

    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let mut client = TestWsClient::connect(addr, None).await;
    // 不正フレーム 19 回送信後に未一致の OP_CLIENT_BATCH_END を挟んでもカウンタはリセットされない
    for _ in 0..19 {
        client.send_binary(&[0xfe]).await;
    }
    let mut unmatched_end = Vec::with_capacity(5);
    unmatched_end.push(OP_CLIENT_BATCH_END);
    unmatched_end.extend_from_slice(&999u32.to_le_bytes());
    client.send_binary(&unmatched_end).await;
    // 20 回目の不正フレームで MAX_INVALID_WS_FRAMES に到達し切断される
    client.send_binary(&[0xfe]).await;

    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match client.recv_frame().await {
                None => return true,
                Some((0x08, _)) => return true,
                Some(_) => continue,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed, "未一致 OP_CLIENT_BATCH_END を挟んでも不正フレーム20回で切断されるべきです");

    server_task.abort();
}

#[tokio::test]
async fn real_tcp_ws_e2e_sends_ws_session_ready_identity_for_auth_and_guest() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'alice', 'h', 50, 0, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let raw_token = "tok_ws_identity_check";
    let token_hash = crate::auth::hash_session_token(raw_token);
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    let expiry = Utc::now().timestamp() + 4;
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
        .bind(&token_hash)
        .bind(&now)
        .bind(expiry)
        .execute(&state.pool)
        .await
        .unwrap();

    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    // 1) 認証済み接続は conn_id / user_id / logout_id（秘密値なし）を返す
    let mut auth_client =
        TestWsClient::connect(addr, Some(&format!("seiryokuzu_session={raw_token}"))).await;
    let auth_frame = auth_client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            b.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON)
                && std::str::from_utf8(&b[1..])
                    .map(|s| s.contains("\"ws_session_ready\""))
                    .unwrap_or(false)
        })
        .await;
    let auth_ev: serde_json::Value = serde_json::from_slice(&auth_frame[1..]).unwrap();
    assert_eq!(auth_ev["type"], "ws_session_ready");
    assert_eq!(auth_ev["bulk_reinforce"], true);
    assert!(auth_ev["conn_id"].as_u64().is_some());
    assert_eq!(auth_ev["user_id"], 1);
    assert_eq!(auth_ev["logout_id"], crate::api::logout_id(raw_token));
    assert_ne!(auth_ev["logout_id"], raw_token);
    assert_ne!(auth_ev["logout_id"], token_hash);

    // 2) 未ログイン接続は conn_id / user_id / logout_id すべて null を返す
    let mut guest_client = TestWsClient::connect(addr, None).await;
    let guest_frame = guest_client
        .recv_binary_matching(Duration::from_secs(3), |b| {
            b.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON)
                && std::str::from_utf8(&b[1..])
                    .map(|s| s.contains("\"ws_session_ready\""))
                    .unwrap_or(false)
        })
        .await;
    let guest_ev: serde_json::Value = serde_json::from_slice(&guest_frame[1..]).unwrap();
    assert_eq!(guest_ev["type"], "ws_session_ready");
    assert!(guest_ev["conn_id"].is_null());
    assert!(guest_ev["user_id"].is_null());
    assert!(guest_ev["logout_id"].is_null());

    // 3) 操作も定期掃除もなくても、30秒後の再照会を待たずに期限で匿名へ移行する。
    auth_client.recv_binary_matching(Duration::from_secs(8), |frame| {
        frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON)
            && serde_json::from_slice::<serde_json::Value>(&frame[1..])
                .is_ok_and(|event| event["type"] == "session_revoked")
    }).await;
    assert!(Utc::now().timestamp() >= expiry);
    assert!(state.ws_user_slots.is_empty());
    assert!(state.ws_token_index.is_empty());
    assert_eq!(state.online_user_count(), 0);

    server_task.abort();
}

#[tokio::test]
async fn real_tcp_ws_e2e_legacy_faction_change_sends_rejection_and_close_then_releases_slot() {
    let pool = init_memory_db().await.unwrap();
    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, 'F1', 1, 1, ?), (2, 1, 'F2', 2, 1, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'legacy_u1', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&pool)
        .await
        .unwrap();
    let raw_token = "tok_legacy_faction_change";
    let token_hash = crate::auth::hash_session_token(raw_token);
    sqlx::query("INSERT INTO sessions (token, user_id, created_at, expires_at_unix) VALUES (?, 1, ?, ?)")
        .bind(&token_hash)
        .bind(&now)
        .bind(Utc::now().timestamp() + 3600)
        .execute(&pool)
        .await
        .unwrap();

    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = Arc::new(AppState::new(test_config(), pool, board, params, 1));
    *state.phase_override.write() = Some(SeasonPhase::Active);
    let app = axum::Router::new()
        .route("/ws", axum::routing::get(ws_handler))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    // 1) 旧タブが勢力1として接続
    let mut client =
        TestWsClient::connect(addr, Some(&format!("seiryokuzu_session={raw_token}"))).await;
    client.assert_tick_sync(50).await;

    // 2) 別タブで所属勢力が 1 -> 2 に変更された
    sqlx::query("UPDATE users SET faction_id = 2 WHERE id = 1")
        .execute(&state.pool)
        .await
        .unwrap();

    // 3) 旧タブが expected_faction_id を含まない旧形式 OP_CLIENT_ACTION (8バイト) を送信
    let mut legacy_action = Vec::with_capacity(8);
    legacy_action.push(crate::protocol::OP_CLIENT_ACTION);
    legacy_action.extend_from_slice(&10u16.to_le_bytes()); // x
    legacy_action.extend_from_slice(&10u16.to_le_bytes()); // y
    legacy_action.push(0); // mode = paint
    legacy_action.push(1); // color_id
    legacy_action.push(0); // confirm_war = 0
    client.send_binary(&legacy_action).await;

    // 4) 拒否理由（OP_SERVER_ACTION_RESULT / STATUS_ERROR）が届き、続けて Close されて切断される
    let mut saw_rejection = false;
    let mut saw_close = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && (!saw_rejection || !saw_close) {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remain, client.recv_frame()).await {
            Ok(Some((0x02, payload)))
                if payload.first() == Some(&crate::protocol::OP_SERVER_ACTION_RESULT)
                    && payload.len() >= 12 =>
            {
                assert_eq!(payload[1], crate::protocol::STATUS_ERROR);
                let msg_len = u16::from_le_bytes([payload[10], payload[11]]) as usize;
                let msg = std::str::from_utf8(&payload[12..12 + msg_len]).unwrap();
                assert!(
                    msg.contains("所属勢力が変わりました"),
                    "予期しない拒否メッセージ: {msg}"
                );
                saw_rejection = true;
            }
            Ok(Some((0x08, payload))) => {
                if payload.len() >= 2 {
                    let code = u16::from_be_bytes([payload[0], payload[1]]);
                    assert_eq!(code, 1000);
                    let reason = std::str::from_utf8(&payload[2..]).unwrap_or("");
                    assert_eq!(reason, "faction_changed_resync");
                }
                saw_close = true;
            }
            Ok(None) => {
                saw_close = true;
            }
            Ok(Some(_)) => {}
            Err(_) => break,
        }
    }
    assert!(saw_rejection, "旧タブへ所属変更の拒否応答が届くべきです");
    assert!(saw_close, "拒否応答後にサーバーが接続を閉じるべきです");

    // 盤面は塗られていないこと
    {
        let b = state.board.read();
        assert_eq!(b.cells[b.idx(10, 10)].faction_id, 0);
    }

    // 5) ユーザー WS 枠が解放され、即座に再接続できること
    state
        .wait_for_user_ws_slots_released(&[1], Duration::from_secs(2))
        .await;
    assert_eq!(state.online_user_count(), 0, "旧タブ切断後にユーザー WS 枠が解放されるべきです");
    let mut reconnected =
        TestWsClient::connect(addr, Some(&format!("seiryokuzu_session={raw_token}"))).await;
    reconnected.assert_tick_sync(50).await;

    server_task.abort();
}

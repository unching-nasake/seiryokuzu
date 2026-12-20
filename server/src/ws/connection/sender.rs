use super::*;

pub(super) struct SocketSender {
    pub ws_sender: futures_util::stream::SplitSink<WebSocket, Message>,
    pub direct_session: Option<crate::state::WsSenderHandle>,
    pub send_state: Arc<AppState>,
    pub send_overflowed: Arc<AtomicBool>,
    pub send_overflow_notify: Arc<Notify>,
    pub shutdown_rx: tokio::sync::watch::Receiver<bool>,
    pub reply_rx: mpsc::Receiver<Bytes>,
    pub origin_ack_rx: mpsc::Receiver<Bytes>,
    pub direct_rx: mpsc::Receiver<Bytes>,
    pub bcast_event_rx: tokio::sync::broadcast::Receiver<Bytes>,
    pub bcast_diff_rx: tokio::sync::broadcast::Receiver<Bytes>,
}

impl SocketSender {
    pub(super) async fn run(self, init_sync: Vec<u8>, pre_queued_bcast: Vec<Bytes>, init_online: Bytes) {
        let Self {
            mut ws_sender, direct_session, send_state, send_overflowed, send_overflow_notify,
            mut shutdown_rx, mut reply_rx, mut origin_ack_rx, mut direct_rx, mut bcast_event_rx, mut bcast_diff_rx,
        } = self;
        const SEND_TIMEOUT: Duration = Duration::from_secs(10);
        const SHUTDOWN_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
        const PING_INTERVAL: Duration = Duration::from_secs(30);
        if *shutdown_rx.borrow() {
            let _ = tokio::time::timeout(SHUTDOWN_CLOSE_TIMEOUT, ws_sender.send(Message::Close(None))).await;
            return;
        }
        // 登録後の AP 再取得や初期フレーム送信中に失効したら、古い AP・認証完了を送らず再接続に委ねる。
        let setup_session_lost = || {
            direct_session.as_ref()
                .is_some_and(|session| !session.can_send_direct(Utc::now().timestamp()))
        };
        if setup_session_lost() {
            return;
        }
        // 初期同期フレームを先頭で直接送信し、その後に退避フレーム、末尾に最新の同接人数を順序通り送る（シャットダウン監視付き）
        for msg in std::iter::once(Bytes::from(init_sync))
            .chain(pre_queued_bcast)
            .chain(std::iter::once(init_online))
        {
            tokio::select! {
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        let _ = tokio::time::timeout(SHUTDOWN_CLOSE_TIMEOUT, ws_sender.send(Message::Close(None))).await;
                        return;
                    }
                }
                send_res = tokio::time::timeout(SEND_TIMEOUT, ws_sender.send(Message::Binary(msg))) => {
                    match send_res {
                        Ok(Ok(())) => {}
                        _ => return,
                    }
                }
            }
        }
        // 認証済み接続では最初の応答が ws_session_ready。
        let mut ready_pending = direct_session.is_some();
        // ブロードキャスト受信でタイマーがリセットされないよう interval を使用する
        let mut ping_interval = tokio::time::interval(PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_interval.tick().await;
        'send_loop: loop {
            if direct_session.as_ref().is_none_or(|s| s.revoked.load(Ordering::Acquire)) {
                discard_pending_direct_events(&mut direct_rx, &send_overflowed);
                while origin_ack_rx.try_recv().is_ok() {}
            } else if send_overflowed.swap(false, Ordering::AcqRel) {
                // 溢れ前の古い通知・ACK が再同期要求の後に届かないよう、滞留通知を破棄してからメタデータ再同期を促す
                let mut dropped = drain_direct_events_on_overflow(&mut direct_rx);
                while origin_ack_rx.try_recv().is_ok() {
                    dropped += 1;
                }
                send_state
                    .ws_direct_overflow_count
                    .fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    "個別 WebSocket チャネル溢れにより滞留通知 {} 件を破棄し metadata_resync_required を送信します",
                    dropped
                );
                let msg = encode_event_json(r#"{"type":"metadata_resync_required"}"#);
                if !send_frame_with_shutdown(
                    &mut ws_sender,
                    Message::Binary(msg.into()),
                    &mut shutdown_rx,
                    SEND_TIMEOUT,
                    SHUTDOWN_CLOSE_TIMEOUT,
                )
                .await
                {
                    break;
                }
            }
            tokio::select! {
                biased;
                res = shutdown_rx.changed() => {
                    if res.is_err() || *shutdown_rx.borrow() {
                        let _ = tokio::time::timeout(SHUTDOWN_CLOSE_TIMEOUT, ws_sender.send(Message::Close(None))).await;
                        break;
                    }
                }
                _ = send_overflow_notify.notified() => {}
                reply_opt = reply_rx.recv() => {
                    match reply_opt {
                        Some(payload) => {
                            if ready_pending {
                                if setup_session_lost() {
                                    return;
                                }
                                ready_pending = false;
                            }
                            if !send_frame_with_shutdown(
                                &mut ws_sender,
                                Message::Binary(payload),
                                &mut shutdown_rx,
                                SEND_TIMEOUT,
                                SHUTDOWN_CLOSE_TIMEOUT,
                            )
                            .await
                            {
                                break;
                            }
                        }
                        None => {
                            let _ = tokio::time::timeout(
                                SHUTDOWN_CLOSE_TIMEOUT,
                                ws_sender.send(Message::Close(Some(axum::extract::ws::CloseFrame {
                                    code: axum::extract::ws::close_code::NORMAL,
                                    reason: "faction_changed_resync".into(),
                                }))),
                            )
                            .await;
                            break;
                        }
                    }
                }
                Some(payload) = origin_ack_rx.recv() => {
                    // 送信元限定の残高付き ACK も送信直前にセッション失効・期限切れを確認する
                    if !should_send_authenticated_origin_ack(direct_session.as_ref(), Utc::now().timestamp()) {
                        continue;
                    }
                    if !send_frame_with_shutdown(
                        &mut ws_sender,
                        Message::Binary(payload),
                        &mut shutdown_rx,
                        SEND_TIMEOUT,
                        SHUTDOWN_CLOSE_TIMEOUT,
                    )
                    .await
                    {
                        break;
                    }
                }
                Some(payload) = direct_rx.recv() => {
                    // キュー滞留中の自然失効も送信直前に確認する。
                    if !direct_session.as_ref().is_some_and(|s| s.can_send_direct(Utc::now().timestamp())) {
                        continue;
                    }
                    if !send_frame_with_shutdown(
                        &mut ws_sender,
                        Message::Binary(payload),
                        &mut shutdown_rx,
                        SEND_TIMEOUT,
                        SHUTDOWN_CLOSE_TIMEOUT,
                    )
                    .await
                    {
                        break;
                    }
                }
                res = bcast_event_rx.recv() => {
                    match res {
                        Ok(payload) => {
                            if !send_frame_with_shutdown(
                                &mut ws_sender,
                                Message::Binary(payload),
                                &mut shutdown_rx,
                                SEND_TIMEOUT,
                                SHUTDOWN_CLOSE_TIMEOUT,
                            )
                            .await
                            {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            send_state
                                .ws_broadcast_lag_count
                                .fetch_add(1, Ordering::Relaxed);
                            send_state
                                .ws_broadcast_event_lag_count
                                .fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(
                                "WebSocket 重要イベント受信が遅延し {} フレーム欠落したため再同期通知を送信します",
                                skipped
                            );
                            for ev_json in [
                                r#"{"type":"resync_required"}"#,
                                r#"{"type":"metadata_resync_required"}"#,
                            ] {
                                let msg = encode_event_json(ev_json);
                                if !send_frame_with_shutdown(
                                    &mut ws_sender,
                                    Message::Binary(msg.into()),
                                    &mut shutdown_rx,
                                    SEND_TIMEOUT,
                                    SHUTDOWN_CLOSE_TIMEOUT,
                                )
                                .await
                                {
                                    // 内側 for のみ抜けると切断済みソケットの送信ループが残存するため外側ループごと終了する
                                    break 'send_loop;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                _ = ping_interval.tick() => {
                    // 30秒ごとに WebSocket Ping を送信して死活監視する
                    if !send_frame_with_shutdown(
                        &mut ws_sender,
                        Message::Ping(Bytes::new()),
                        &mut shutdown_rx,
                        SEND_TIMEOUT,
                        SHUTDOWN_CLOSE_TIMEOUT,
                    )
                    .await
                    {
                        break;
                    }
                }
                res = bcast_diff_rx.recv() => {
                    match res {
                        Ok(payload) => {
                            let Some(lagged_skipped) = send_diff_batch(
                                &mut ws_sender, payload, &mut bcast_diff_rx, &mut shutdown_rx, SEND_TIMEOUT,
                            ).await else { break };
                            if let Some(skipped) = lagged_skipped {
                                send_state
                                    .ws_broadcast_lag_count
                                    .fetch_add(1, Ordering::Relaxed);
                                tracing::warn!(
                                    "WebSocket 盤面差分受信が遅延し {} フレーム欠落したため resync_required を送信します",
                                    skipped
                                );
                                let msg = encode_event_json(r#"{"type":"resync_required"}"#);
                                if !send_frame_with_shutdown(
                                    &mut ws_sender,
                                    Message::Binary(msg.into()),
                                    &mut shutdown_rx,
                                    SEND_TIMEOUT,
                                    SHUTDOWN_CLOSE_TIMEOUT,
                                )
                                .await
                                {
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            send_state
                                .ws_broadcast_lag_count
                                .fetch_add(1, Ordering::Relaxed);
                            tracing::warn!(
                                "WebSocket 盤面差分受信が遅延し {} フレーム欠落したため resync_required を送信します",
                                skipped
                            );
                            let msg = encode_event_json(r#"{"type":"resync_required"}"#);
                            if !send_frame_with_shutdown(
                                &mut ws_sender,
                                Message::Binary(msg.into()),
                                &mut shutdown_rx,
                                SEND_TIMEOUT,
                                SHUTDOWN_CLOSE_TIMEOUT,
                            )
                            .await
                            {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }
}

async fn send_diff_batch<S: futures_util::Sink<Message> + Unpin>(
    sink: &mut S,
    first: Bytes,
    rx: &mut tokio::sync::broadcast::Receiver<Bytes>,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    timeout: Duration,
) -> Option<Option<u64>> {
    // バッチ全体を一つの期限で制限する。途中で中断したソケットは再利用しない。
    let batch = async {
        // 版番号の連続性を保つため各フレームはそのまま送り、単発差分の flush をまとめる。
        // 待機中は受信をポーリングしないため、追加差分ごとの起床も発生しない。
        if first.len() == 13 + 12 && rx.is_empty() {
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        let mut size = first.len();
        sink.feed(Message::Binary(first)).await.ok()?;
        let mut lag = None;
        for _ in 1..16 {
            if size >= 64 * 1024 {
                break;
            }
            match rx.try_recv() {
                Ok(next) => {
                    size += next.len();
                    sink.feed(Message::Binary(next)).await.ok()?;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(n)) => {
                    lag = Some(n);
                    break;
                }
                Err(_) => break,
            }
        }
        sink.flush().await.ok()?;
        Some(lag)
    };
    tokio::select! {
        biased;
        _ = shutdown.wait_for(|stop| *stop) => None,
        result = tokio::time::timeout(timeout, batch) => result.ok().flatten(),
    }
}

#[tokio::test(start_paused = true)]
async fn consecutive_single_diffs_share_one_flush_in_version_order() {
    let (tx, mut rx) = tokio::sync::broadcast::channel(8);
    let (_stop, mut shutdown) = tokio::sync::watch::channel(false);
    let mut frames = Vec::new();
    let mut sink = Box::pin(futures_util::sink::unfold(&mut frames, |out, msg| async move {
        out.push(msg);
        Ok::<_, ()>(out)
    }));
    let first = Bytes::from(vec![1; 25]);
    let second = Bytes::from(vec![2; 25]);
    let send = send_diff_batch(&mut sink, first.clone(), &mut rx, &mut shutdown, Duration::from_secs(1));
    let (result, _) = tokio::join!(send, async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        tx.send(second.clone()).unwrap();
    });
    assert_eq!(result, Some(None));
    drop(sink);
    assert_eq!(frames, [Message::Binary(first), Message::Binary(second)]);
}

#[tokio::test(start_paused = true)]
async fn slow_diff_batch_shares_one_deadline() {
    let mut sink = Box::pin(futures_util::sink::unfold((), |(), _: Message| async {
        tokio::time::sleep(Duration::from_secs(6)).await;
        Ok::<_, ()>(())
    }));
    let (tx, mut rx) = tokio::sync::broadcast::channel(8);
    tx.send(Bytes::new()).unwrap();
    let (_stop, mut shutdown) = tokio::sync::watch::channel(false);
    let start = tokio::time::Instant::now();
    let limit = Duration::from_secs(10);
    assert!(send_diff_batch(&mut sink, Bytes::new(), &mut rx, &mut shutdown, limit).await.is_none());
    assert_eq!(start.elapsed(), limit);
}

async fn send_frame_with_shutdown<S, E>(
    ws_sender: &mut S,
    msg: Message,
    shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
    send_timeout: Duration,
    close_timeout: Duration,
) -> bool
where
    S: SinkExt<Message, Error = E> + Unpin,
{
    if *shutdown_rx.borrow() {
        let _ = tokio::time::timeout(close_timeout, ws_sender.send(Message::Close(None))).await;
        return false;
    }
    tokio::select! {
        biased;
        res = shutdown_rx.changed() => {
            if res.is_err() || *shutdown_rx.borrow() {
                let _ = tokio::time::timeout(close_timeout, ws_sender.send(Message::Close(None))).await;
                return false;
            }
            false
        }
        send_res = tokio::time::timeout(send_timeout, ws_sender.send(msg)) => {
            matches!(send_res, Ok(Ok(())))
        }
    }
}

#[tokio::test(start_paused = true)]
async fn send_frame_with_shutdown_aborts_stalled_send_immediately() {
    let mut sink = Box::pin(futures_util::sink::unfold((), |(), _: Message| async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok::<_, ()>(())
    }));
    let (stop_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let send_fut = send_frame_with_shutdown(
        &mut sink,
        Message::Binary(Bytes::from_static(b"hello")),
        &mut shutdown_rx,
        Duration::from_secs(10),
        Duration::from_millis(50),
    );
    let (sent, _) = tokio::join!(send_fut, async {
        tokio::task::yield_now().await;
        stop_tx.send(true).unwrap();
    });
    assert!(!sent);
}

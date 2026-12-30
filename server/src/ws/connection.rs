use super::action::{
    process_cell_action_batch_with_segment, process_cell_action_inner, ActionSessionContext,
    BatchEncirclementDiscountState,
};
use super::batch_log::{
    flush_active_batch, ActivePaintBatch, BATCH_FLUSH_IDLE_TIMEOUT, MAX_BATCH_LOG_CELLS,
};
use crate::auth;
use crate::protocol::{
    encode_action_result, encode_event_json, encode_tick_sync, encode_wire_ap, ClientActionMsg,
    ClientBatchActionMsg, ClientBatchEndMsg, AP_UNCHANGED, OP_CLIENT_ACTION,
    OP_CLIENT_BATCH_ACTION, OP_CLIENT_BATCH_END, OP_CLIENT_PING, OP_SERVER_ACTION_RESULT,
    OP_SERVER_PONG, OP_SERVER_TICK_SYNC, STATUS_ERROR, STATUS_OK,
};
use crate::state::{AppState, MAX_WS_ANON_TOTAL, MAX_WS_PER_IP, MAX_WS_PER_USER, MAX_WS_TOTAL};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{ConnectInfo, State, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use chrono::Utc;
use dashmap::mapref::entry::Entry;
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::{timeout_at, Instant as TokioInstant};

const WS_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const OTHER_TAB_AP_SYNC_COALESCE_MS: u64 = 150;

/// 同一ユーザーの別タブ向け AP 同期イベントを連続操作時に集約し、操作元接続を除外して配信する
#[derive(Debug, Default)]
pub(crate) struct OtherTabApSyncCoalescer {
    last_sent_at: Option<TokioInstant>,
    last_sent_version: u64,
    pending: Option<(i64, u32, u64, TokioInstant)>,
}

impl OtherTabApSyncCoalescer {
    pub(crate) fn on_action_reply(
        &mut self,
        state: &AppState,
        uid: i64,
        origin_conn_id: Option<u64>,
        reply: &[u8],
    ) {
        if reply.len() < 10 || reply[0] != OP_SERVER_ACTION_RESULT || reply[1] != STATUS_OK {
            return;
        }
        let cost_ap = u16::from_le_bytes([reply[8], reply[9]]);
        if cost_ap == 0 {
            return;
        }
        let new_ap = u32::from_le_bytes([reply[2], reply[3], reply[4], reply[5]]);
        if new_ap == AP_UNCHANGED {
            return;
        }
        if !state.has_other_user_conns(uid, origin_conn_id) {
            self.pending = None;
            return;
        }
        // AP確定時の排他内で採番された版を優先し、通知保存待ち等で応答順が逆転しても古い版で上書きしない
        let ap_version = crate::protocol::decode_action_result_ap_version(reply)
            .unwrap_or_else(|| state.next_user_ap_version(uid));
        if ap_version <= self.last_sent_version
            || self.pending.is_some_and(|(_, _, pv, _)| ap_version <= pv)
        {
            return;
        }
        let now = TokioInstant::now();
        let coalesce = Duration::from_millis(OTHER_TAB_AP_SYNC_COALESCE_MS);
        if self
            .last_sent_at
            .is_none_or(|t| now.saturating_duration_since(t) >= coalesce)
        {
            self.pending = None;
            self.last_sent_at = Some(now);
            self.last_sent_version = ap_version;
            Self::dispatch(state, uid, origin_conn_id, new_ap, ap_version);
        } else {
            let deadline = self.last_sent_at.unwrap() + coalesce;
            self.pending = Some((uid, new_ap, ap_version, deadline));
        }
    }

    pub(crate) fn next_deadline(&self) -> Option<TokioInstant> {
        self.pending.map(|(_, _, _, d)| d)
    }

    pub(crate) fn flush_if_due(
        &mut self,
        state: &AppState,
        origin_conn_id: Option<u64>,
        now: TokioInstant,
    ) {
        if let Some((uid, ap, ap_version, deadline)) = self.pending {
            if deadline <= now {
                self.pending = None;
                if ap_version > self.last_sent_version {
                    self.last_sent_at = Some(now);
                    self.last_sent_version = ap_version;
                    Self::dispatch(state, uid, origin_conn_id, ap, ap_version);
                }
            }
        }
    }

    pub(crate) fn flush_now(&mut self, state: &AppState, origin_conn_id: Option<u64>) {
        if let Some((uid, ap, ap_version, _)) = self.pending.take() {
            if ap_version > self.last_sent_version {
                self.last_sent_at = Some(TokioInstant::now());
                self.last_sent_version = ap_version;
                Self::dispatch(state, uid, origin_conn_id, ap, ap_version);
            }
        }
    }

    fn dispatch(
        state: &AppState,
        uid: i64,
        origin_conn_id: Option<u64>,
        ap: u32,
        ap_version: u64,
    ) {
        let payload = encode_event_json(&format!(
            r#"{{"type":"ap_synced","ap":{ap},"ap_version":{ap_version}}}"#
        ));
        state.send_event_to_other_user_conns(uid, origin_conn_id, payload);
    }
}

/// ログイン中ユーザー数更新イベントをバイナリフレームへエンコードする
pub(crate) fn encode_online_users_event(count: usize) -> Vec<u8> {
    encode_event_json(&format!(r#"{{"type":"online_users","count":{}}}"#, count))
}

/// 個別通知登録後に一貫した `(AP, faction_id, ap_version)` を読み取る。
/// 読取中に本人または全員向けの AP 更新が進んだ場合だけ `action_mutex` を取って1回再取得し、
/// 他人の更新による不要な全体排他と残高・版の不整合の両方を防ぐ。
pub(super) async fn read_consistent_user_init(state: &AppState, uid: i64) -> (u32, u16, u64) {
    let (ap, fid, ver, _, _) = read_consistent_user_init_inner(state, uid, || async {}).await;
    (ap, fid, ver)
}

pub(super) async fn read_consistent_user_init_inner<F, Fut>(
    state: &AppState,
    uid: i64,
    after_first_read: F,
) -> (u32, u16, u64, usize, usize)
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let query_user = || async {
        sqlx::query_as::<_, (i64, Option<i64>)>("SELECT ap, faction_id FROM users WHERE id = ?")
            .bind(uid)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
            .map(|(ap, fid)| {
                let fid_u16 = fid.and_then(|v| u16::try_from(v).ok()).unwrap_or(0);
                (encode_wire_ap(ap), fid_u16)
            })
            .unwrap_or((AP_UNCHANGED, 0))
    };
    let pre_marker = state.relevant_ap_sync_marker(uid);
    let pre_seq = state.user_ap_sync_seq.load(Ordering::Acquire);
    let (ap, fid) = query_user().await;
    let mut sql_count = 1usize;
    let mut lock_count = 0usize;
    after_first_read().await;
    let post_marker = state.relevant_ap_sync_marker(uid);
    if pre_marker == post_marker {
        return (ap, fid, pre_seq, sql_count, lock_count);
    }
    let _guard = state.action_mutex.lock().await;
    lock_count += 1;
    let (ap, fid) = query_user().await;
    sql_count += 1;
    let ver = state.user_ap_sync_seq.load(Ordering::Acquire);
    (ap, fid, ver, sql_count, lock_count)
}

/// WebSocket 接続数・IP別・ユーザー別接続数を RAII で管理するガード
pub(super) struct WsConnectionGuard {
    pub(super) state: Arc<AppState>,
    pub(super) ip: String,
    pub(super) ip_counted: bool,
    pub(super) anon_counted: bool,
    pub(super) user_id: Option<i64>,
    pub(super) conn_id: Option<u64>,
    pub(super) session_token: Option<String>,
    connected: bool,
    user_online: bool,
    pub(super) suppress_disconnect_record: Option<Arc<AtomicBool>>,
    pub(super) session_season_id: i64,
    pub(super) session_map_gen: u64,
}

impl WsConnectionGuard {
    pub(super) fn try_reserve(state: &Arc<AppState>, ip: String) -> Option<Self> {
        state
            .ws_total_slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_WS_TOTAL).then_some(n + 1)
            })
            .ok()?;
        Some(Self {
            state: Arc::clone(state),
            ip,
            ip_counted: false,
            anon_counted: false,
            user_id: None,
            conn_id: None,
            session_token: None,
            connected: false,
            user_online: false,
            suppress_disconnect_record: None,
            session_season_id: state.current_season_id(),
            session_map_gen: state.map_generation.load(Ordering::Acquire),
        })
    }

    pub(super) fn try_reserve_user(&mut self, uid: i64) -> bool {
        if let Some(reserved) = self.user_id {
            return reserved == uid;
        }
        let mut slots = self.state.ws_user_slots.entry(uid).or_insert(0);
        if *slots >= MAX_WS_PER_USER {
            return false;
        }
        *slots += 1;
        self.user_id = Some(uid);
        true
    }

    pub(super) fn mark_connected(&mut self) {
        if self.connected {
            return;
        }
        self.connected = true;
        self.state.online_count.fetch_add(1, Ordering::AcqRel);
        if self.anon_counted {
            self.state.anon_online_count.fetch_add(1, Ordering::AcqRel);
        }
    }

    // アップグレード後のセッション再検証と送信先登録が完了した接続だけを集計する。
    pub(super) fn mark_user_online(&mut self) {
        if !self.connected || self.user_online {
            return;
        }
        let Some(uid) = self.user_id else { return };
        let _presence = self.state.ws_presence_lock.read();
        let key = (self.session_map_gen, uid);
        let is_current_gen = self.state.current_season_id() == self.session_season_id
            && self.state.map_generation.load(Ordering::Acquire) == self.session_map_gen;
        let became_online = match self.state.ws_user_counts.entry(key) {
            Entry::Occupied(mut entry) => {
                *entry.get_mut() += 1;
                false
            }
            Entry::Vacant(entry) => {
                if is_current_gen {
                    self.state.record_account_presence(self.session_map_gen, true);
                }
                entry.insert(1);
                true
            }
        };
        self.user_online = true;
        if became_online && is_current_gen {
            self.state.invalidate_online_users_cache();
            self.state.notify_online_users_changed();
        }
    }

    /// 認証済みユーザーの個別送信チャネル登録および接続数カウントを即時解除する（重複呼び出し安全）
    pub(super) fn release_user_slot(&mut self) {
        let suppress_disconnect = self
            .suppress_disconnect_record
            .take()
            .is_some_and(|f| f.load(Ordering::Acquire));
        if let Some(uid) = self.user_id.take() {
            let fallback_token = self.session_token.take();
            if let Some(conn_id) = self.conn_id.take() {
                self.state.unregister_ws_user_sender_with_token(
                    uid,
                    conn_id,
                    fallback_token.as_deref(),
                );
            }
            if self.user_online {
                self.user_online = false;
                self.release_online_user(uid, suppress_disconnect);
            }
            if let Entry::Occupied(mut entry) = self.state.ws_user_slots.entry(uid) {
                *entry.get_mut() -= 1;
                if *entry.get() == 0 {
                    entry.remove();
                }
            }
        }
    }

    fn release_online_user(&self, uid: i64, suppress_disconnect: bool) {
        #[cfg(test)]
        {
            let hook = self.state.before_disconnect_hook.lock().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let _presence = self.state.ws_presence_lock.read();
        let key = (self.session_map_gen, uid);
        let is_current_gen = self.state.current_season_id() == self.session_season_id
            && self.state.map_generation.load(Ordering::Acquire) == self.session_map_gen;
        let mut became_offline = false;
        if let Entry::Occupied(mut entry) = self.state.ws_user_counts.entry(key) {
            if *entry.get() <= 1 {
                if is_current_gen {
                    self.state.record_account_presence(self.session_map_gen, false);
                }
                entry.remove();
                became_offline = true;
            } else {
                *entry.get_mut() -= 1;
            }
        }
        // 旧世代の接続解放は新世代の件数・キャッシュ・切断時刻へ一切影響させない
        if became_offline && is_current_gen {
            if !suppress_disconnect {
                self.state.record_user_disconnected(
                    uid,
                    self.session_season_id,
                    self.session_map_gen,
                    Utc::now().timestamp(),
                );
            }
            self.state.invalidate_online_users_cache();
            self.state.notify_online_users_changed();
        }
    }

    /// 匿名（未認証）接続枠を CAS で1つ確保する（すでに確保済みなら true）
    pub(super) fn try_acquire_anon_slot(&mut self) -> bool {
        if self.anon_counted {
            return true;
        }
        if self
            .state
            .ws_anon_slots
            .try_update(Ordering::AcqRel, Ordering::Acquire, |c| {
                if c < MAX_WS_ANON_TOTAL {
                    Some(c + 1)
                } else {
                    None
                }
            })
            .is_ok()
        {
            self.anon_counted = true;
            if self.connected {
                self.state.anon_online_count.fetch_add(1, Ordering::AcqRel);
            }
            true
        } else {
            false
        }
    }
}

struct BatchFinalizer<'a>(&'a AppState);

impl<'a> BatchFinalizer<'a> {
    fn begin(state: &'a AppState) -> Self {
        state.ws_finalizing.fetch_add(1, Ordering::AcqRel);
        Self(state)
    }
}

impl Drop for BatchFinalizer<'_> {
    fn drop(&mut self) {
        self.0.ws_finalizing.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Drop for WsConnectionGuard {
    fn drop(&mut self) {
        if self.connected {
            if self.anon_counted {
                self.state.anon_online_count.fetch_sub(1, Ordering::AcqRel);
            }
            self.state.online_count.fetch_sub(1, Ordering::AcqRel);
        }
        if self.anon_counted {
            self.state.ws_anon_slots.fetch_sub(1, Ordering::AcqRel);
        }

        // IP 別接続数を加算済みの場合のみデクリメントし、0 になったらエントリを削除
        if self.ip_counted {
            if let Entry::Occupied(mut entry) = self.state.ws_ip_counts.entry(self.ip.clone()) {
                if *entry.get() <= 1 {
                    entry.remove();
                } else {
                    *entry.get_mut() -= 1;
                }
            }
        }

        // 認証済みユーザー別送信チャネルと接続数をデクリメントし、0 になったらエントリを削除
        self.release_user_slot();
        self.state.ws_total_slots.fetch_sub(1, Ordering::AcqRel);
    }
}

/// WebSocket 接続ハンドラ (/ws)
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    // シャットダウン処理中は新規 WebSocket 接続を受け付けない
    if state.is_shutting_down() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }

    // Origin ヘッダを検証し、不正なクロスサイト WebSocket 接続を拒否する（信頼済みプロキシ時のみ X-Forwarded-Proto を信頼）
    if !auth::is_valid_ws_origin(
        &headers,
        &state.config.allowed_origins,
        state.config.dev_mode,
        state.config.is_trusted_proxy(addr.ip()),
        state.config.cookie_secure && !state.config.dev_mode,
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }

    let ip = auth::extract_client_ip_with_config(addr, &headers, &state.config);

    // DB セッション照会の前に IP 単位のハンドシェイク・レート制限を適用する
    if !state.ws_handshake_limiter.check_and_consume(&ip) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }

    let deadline = TokioInstant::now() + WS_SETUP_TIMEOUT;
    let Some(mut guard) = WsConnectionGuard::try_reserve(&state, ip.clone()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };

    let ip_ok = match state.ws_ip_counts.entry(ip.clone()) {
        Entry::Occupied(mut entry) => {
            if *entry.get() >= MAX_WS_PER_IP {
                false
            } else {
                *entry.get_mut() += 1;
                true
            }
        }
        Entry::Vacant(entry) => {
            entry.insert(1);
            true
        }
    };
    if !ip_ok {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    guard.ip_counted = true;

    let mut token = auth::extract_cookie(&headers, "seiryokuzu_session");
    let user_id = match token.as_deref() {
        Some(tok) => match timeout_at(deadline, state.try_resolve_active_user_session(tok)).await {
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            Ok(Ok(user_id)) => user_id,
            Ok(Err(e)) => {
                tracing::warn!("WS 接続時のセッション照会に失敗しました: {}", e);
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        },
        None => None,
    };
    if user_id.is_none() {
        // 無効トークンによる後続の不要な DB 照会を抑止するためクリアする
        token = None;
        // 未認証（匿名）WebSocket 接続枠を制限し、認証済みプレイヤーの接続枠を保護する
        if !guard.try_acquire_anon_slot() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }

    if let Some(uid) = user_id {
        if !guard.try_reserve_user(uid) {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        let recorded_ip = auth::extract_recorded_client_ip(addr, &headers, &state.config);
        let user_agent = auth::extract_user_agent(&headers);
        state.record_user_client_meta(
            uid,
            guard.session_season_id,
            guard.session_map_gen,
            recorded_ip,
            user_agent,
        );
    }

    // Axum の upgrade 待ちが長引いても、予約枠を保持するタスクは期限で終了する。
    let (socket_tx, socket_rx) = oneshot::channel();
    tokio::spawn(run_connection(deadline, socket_rx, guard, token, user_id));
    ws.max_message_size(4096)
        .max_frame_size(4096)
        .on_upgrade(move |socket| async move {
            let _ = socket_tx.send(socket);
        })
        .into_response()
}

/// init_sync 生成直前までに滞留した古い tick_sync を除去しつつ、重要イベントと盤面差分を分離して上限付きで退避する
pub(super) fn drain_pre_queued_broadcast(
    bcast_event_rx: &mut tokio::sync::broadcast::Receiver<Bytes>,
    broadcast_event_tx: &tokio::sync::broadcast::Sender<Bytes>,
    bcast_diff_rx: &mut tokio::sync::broadcast::Receiver<Bytes>,
    broadcast_diff_tx: &tokio::sync::broadcast::Sender<Bytes>,
    lag_counter: &AtomicU64,
    event_lag_counter: &AtomicU64,
) -> (Vec<Bytes>, bool) {
    const MAX_PRE_QUEUED_BCAST: usize = 256;
    const MAX_PRE_DRAIN_ITERS: usize = 4096;

    let mut pre_queued_events: Vec<Bytes> = Vec::new();
    let mut tick_drained = false;
    let mut event_overflow = false;
    let mut event_drained_to_end = false;
    for _ in 0..MAX_PRE_DRAIN_ITERS {
        match bcast_event_rx.try_recv() {
            Ok(frame) => {
                if frame.first() == Some(&OP_SERVER_TICK_SYNC) {
                    tick_drained = true;
                } else {
                    if pre_queued_events.len() >= MAX_PRE_QUEUED_BCAST {
                        event_overflow = true;
                        break;
                    }
                    pre_queued_events.push(frame);
                }
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(skipped)) => {
                tracing::warn!(
                    "WebSocket 初期接続退避中に重要イベントチャネルが遅延し {} フレーム欠落しました",
                    skipped
                );
                event_overflow = true;
                break;
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            | Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                event_drained_to_end = true;
                break;
            }
        }
    }

    let mut has_resync_required = false;
    if event_overflow || !event_drained_to_end {
        lag_counter.fetch_add(1, Ordering::Relaxed);
        event_lag_counter.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            "WebSocket 初期接続時の重要イベント滞留が上限を超えたため resync_required / metadata_resync_required を送信します"
        );
        pre_queued_events.clear();
        pre_queued_events.push(Bytes::from(encode_event_json(r#"{"type":"resync_required"}"#)));
        pre_queued_events.push(Bytes::from(encode_event_json(
            r#"{"type":"metadata_resync_required"}"#,
        )));
        has_resync_required = true;
        *bcast_event_rx = broadcast_event_tx.subscribe();
    }

    let mut pre_queued_diffs: Vec<Bytes> = Vec::new();
    let mut diff_overflow = false;
    let mut diff_drained_to_end = false;
    for _ in 0..MAX_PRE_DRAIN_ITERS {
        match bcast_diff_rx.try_recv() {
            Ok(frame) => {
                if pre_queued_diffs.len() >= MAX_PRE_QUEUED_BCAST {
                    diff_overflow = true;
                    break;
                }
                pre_queued_diffs.push(frame);
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(skipped)) => {
                tracing::warn!(
                    "WebSocket 初期接続退避中に盤面差分チャネルが遅延し {} フレーム欠落しました",
                    skipped
                );
                diff_overflow = true;
                break;
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            | Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                diff_drained_to_end = true;
                break;
            }
        }
    }

    if diff_overflow || !diff_drained_to_end {
        lag_counter.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            "WebSocket 初期接続時の盤面差分滞留が上限を超えたため resync_required を送信します"
        );
        // 重要イベント（pre_queued_events）は保持したまま、盤面差分のみ再同期要求へ差し替える
        pre_queued_diffs.clear();
        if !has_resync_required {
            pre_queued_diffs.push(Bytes::from(encode_event_json(r#"{"type":"resync_required"}"#)));
        }
        *bcast_diff_rx = broadcast_diff_tx.subscribe();
    }

    pre_queued_events.extend(pre_queued_diffs);
    (pre_queued_events, tick_drained || has_resync_required)
}

/// セッション失効確定時に登録〜再検証の隙間で積まれた個別イベントと溢れフラグを破棄する
pub(super) fn discard_pending_direct_events(
    direct_rx: &mut mpsc::Receiver<Bytes>,
    direct_overflowed: &AtomicBool,
) {
    direct_rx.close();
    while direct_rx.try_recv().is_ok() {}
    direct_overflowed.store(false, Ordering::Release);
}

/// 個別通知チャネル溢れ時に、メタデータ再同期通知より前に滞留していた古い個別通知を破棄し破棄件数を返す
pub(super) fn drain_direct_events_on_overflow(direct_rx: &mut mpsc::Receiver<Bytes>) -> usize {
    let mut dropped = 0usize;
    while direct_rx.try_recv().is_ok() {
        dropped += 1;
    }
    dropped
}

/// ログ集約区間（ActivePaintBatch）が 200 マス上限や時間超過で先に確定した後でも
/// OP_CLIENT_BATCH_END と照合して確定残高を一度だけ通知するためのバッチ終了照合コンテキスト
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveBatchEndContext {
    pub(crate) batch_id: u32,
    pub(crate) user_id: i64,
    pub(crate) faction_id: u16,
    pub(crate) season_id: i64,
    pub(crate) map_generation: u64,
    pub(crate) last_updated_at: tokio::time::Instant,
}

impl ActiveBatchEndContext {
    pub(crate) fn from_log(batch_id: u32, log: &super::batch_log::DeferredTerritoryLog) -> Option<Self> {
        Some(Self {
            batch_id,
            user_id: log.user_id,
            faction_id: log.actor_faction_id.or_else(|| u16::try_from(log.faction_id).ok()).filter(|&id| id > 0)?,
            season_id: log.season_id,
            map_generation: log.map_generation,
            last_updated_at: tokio::time::Instant::now(),
        })
    }

    pub(crate) fn idle_deadline(&self) -> tokio::time::Instant {
        self.last_updated_at + BATCH_FLUSH_IDLE_TIMEOUT
    }
}

/// ログ区間・割引状態・論理バッチ終了照合の3つから次の無操作タイマー期限を算出する
pub(crate) fn next_batch_flush_deadline(
    active_batch: &Option<ActivePaintBatch>,
    active_batch_discount: &Option<BatchEncirclementDiscountState>,
    active_batch_end_ctx: &Option<ActiveBatchEndContext>,
) -> Option<tokio::time::Instant> {
    [
        active_batch.as_ref().map(|b| b.flush_deadline()),
        active_batch_discount
            .as_ref()
            .map(|d| d.last_updated_at + BATCH_FLUSH_IDLE_TIMEOUT),
        active_batch_end_ctx.as_ref().map(|c| c.idle_deadline()),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// 無操作タイムアウト到達時にログ・割引残高・終了照合コンテキストを順序どおり確定・解放する
pub(crate) async fn handle_idle_batch_flush(
    state: &AppState,
    now: tokio::time::Instant,
    active_batch: &mut Option<ActivePaintBatch>,
    active_batch_discount: &mut Option<BatchEncirclementDiscountState>,
    active_batch_end_ctx: &mut Option<ActiveBatchEndContext>,
) {
    if active_batch.as_ref().is_some_and(|b| b.flush_deadline() <= now) {
        flush_active_batch(state, active_batch).await;
    }
    if active_batch_discount
        .as_ref()
        .is_some_and(|d| d.last_updated_at + BATCH_FLUSH_IDLE_TIMEOUT <= now)
    {
        if let Some(ended) = active_batch_discount.take() {
            super::action::paint::record_batch_discount_rounding_debt(state, &ended);
            if active_batch_end_ctx
                .as_ref()
                .is_some_and(|c| c.batch_id == ended.batch_id && c.user_id == ended.user_id)
            {
                *active_batch_end_ctx = None;
            }
        }
    }
    if active_batch_end_ctx
        .as_ref()
        .is_some_and(|c| c.idle_deadline() <= now)
    {
        if let Some(ctx) = active_batch_end_ctx.as_ref() {
            if active_batch_discount
                .as_ref()
                .is_some_and(|d| d.batch_id == ctx.batch_id && d.user_id == ctx.user_id)
            {
                if let Some(ended) = active_batch_discount.take() {
                    super::action::paint::record_batch_discount_rounding_debt(state, &ended);
                }
            }
        }
        *active_batch_end_ctx = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchEndOutcome {
    Unmatched,
    Handled,
    AckOverflow,
    AckClosed,
}

pub(crate) fn should_send_authenticated_origin_ack(
    direct_session: Option<&crate::state::WsSenderHandle>,
    now_unix: i64,
) -> bool {
    direct_session.is_some_and(|s| s.can_send_direct(now_unix))
}

/// OP_CLIENT_BATCH_END をログ区間・割引状態・バッチ終了照合コンテキストと照合し、
/// 割引更新があれば全タブへ残高同期を配信し、送信元接続へは batch_id 付きの確定確認を一度だけ返す。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn finish_client_batch_end(
    state: &AppState,
    end_batch_id: u32,
    active_batch: &mut Option<ActivePaintBatch>,
    active_batch_discount: &mut Option<BatchEncirclementDiscountState>,
    active_batch_end_ctx: &mut Option<ActiveBatchEndContext>,
    origin_ack_tx: Option<&mpsc::Sender<Bytes>>,
) -> BatchEndOutcome {
    let matched_batch_end = active_batch
        .as_ref()
        .is_some_and(|b| b.batch_id == end_batch_id)
        || active_batch_discount
            .as_ref()
            .is_some_and(|s| s.batch_id == end_batch_id)
        || active_batch_end_ctx
            .as_ref()
            .is_some_and(|c| c.batch_id == end_batch_id);
    if !matched_batch_end {
        return BatchEndOutcome::Unmatched;
    }
    let mut end_ctx = active_batch_end_ctx.take_if(|c| c.batch_id == end_batch_id);
    if active_batch
        .as_ref()
        .is_some_and(|b| b.batch_id == end_batch_id)
    {
        if end_ctx.is_none() {
            if let Some(b) = active_batch.as_ref() {
                if b.faction_id > 0 && b.faction_id <= i64::from(u16::MAX) {
                    end_ctx = Some(ActiveBatchEndContext {
                        batch_id: b.batch_id,
                        user_id: b.user_id,
                        faction_id: b.actor_faction_id.unwrap_or(b.faction_id as u16),
                        season_id: b.season_id,
                        map_generation: b.map_generation,
                        last_updated_at: tokio::time::Instant::now(),
                    });
                }
            }
        }
        flush_active_batch(state, active_batch).await;
    }
    let mut confirm_ctx = end_ctx;
    let mut recorded_snapshot: Option<(u64, u64, u64)> = None;
    if active_batch_discount
        .as_ref()
        .is_some_and(|s| s.batch_id == end_batch_id)
    {
        if let Some(ended) = active_batch_discount.take() {
            confirm_ctx = Some(ActiveBatchEndContext {
                batch_id: ended.batch_id,
                user_id: ended.user_id,
                faction_id: ended.faction_id,
                season_id: ended.season_id,
                map_generation: ended.map_generation,
                last_updated_at: ended.last_updated_at,
            });
            // 全タブ向けの残高同期（batch_id なし・同一スナップショットの debt_version 付き）
            recorded_snapshot =
                super::action::paint::record_batch_discount_rounding_debt(state, &ended);
        }
    }
    if let Some(ctx) = confirm_ctx {
        if ctx.season_id == state.current_season_id()
            && ctx.map_generation == state.map_generation.load(Ordering::Acquire)
        {
            let (debt_x100, ttl_ms, debt_version) = recorded_snapshot.unwrap_or_else(|| {
                super::action::paint::peek_batch_discount_rounding_debt_snapshot(
                    state,
                    ctx.user_id,
                    ctx.season_id,
                    ctx.map_generation,
                    ctx.faction_id,
                )
            });
            if let Some(ack_tx) = origin_ack_tx {
                // 送信元接続限定のバッチ終了確定確認（batch_id と同一スナップショットの debt_version 付き）
                let payload =
                    super::action::paint::encode_batch_discount_debt_updated_event_from_snapshot(
                        ctx.user_id,
                        ctx.season_id,
                        ctx.map_generation,
                        ctx.faction_id,
                        debt_x100,
                        ttl_ms,
                        debt_version,
                        Some(end_batch_id),
                    );
                match ack_tx.try_send(Bytes::from(payload)) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        tracing::warn!(
                            "WebSocket 残高付き ACK チャネルが満杯のため metadata_resync_required を促します (user_id={}, batch_id={})",
                            ctx.user_id,
                            end_batch_id
                        );
                        return BatchEndOutcome::AckOverflow;
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        return BatchEndOutcome::AckClosed;
                    }
                }
            }
        }
    }
    BatchEndOutcome::Handled
}

#[allow(clippy::too_many_arguments)]
async fn finish_revoked_session(
    state: &AppState,
    batch: &mut Option<ActivePaintBatch>,
    discount: &mut Option<BatchEncirclementDiscountState>,
    batch_end_ctx: &mut Option<ActiveBatchEndContext>,
    guard: &mut WsConnectionGuard,
    token: &mut Option<String>,
    user: &mut Option<i64>,
    replies: &mpsc::Sender<Bytes>,
    revoked: &AtomicBool,
) -> bool {
    revoked.store(true, Ordering::Release);
    if let Some(ended) = discount.take() {
        super::action::paint::record_batch_discount_rounding_debt(state, &ended);
    }
    *batch_end_ctx = None;
    let keep_open = if token.is_some() {
        revoke_ws_session(guard, token, user, replies)
    } else {
        guard.release_user_slot();
        *user = None;
        guard.try_acquire_anon_slot()
    };
    flush_active_batch(state, batch).await;
    keep_open
}

/// セッション失効時に WS 認証枠を解放して匿名枠へ移行し、クライアントへ session_revoked イベントを通知する（匿名枠満杯時は false）
pub(super) fn revoke_ws_session(
    guard: &mut WsConnectionGuard,
    session_token: &mut Option<String>,
    active_user_id: &mut Option<i64>,
    reply_tx: &mpsc::Sender<Bytes>,
) -> bool {
    guard.release_user_slot();
    *session_token = None;
    *active_user_id = None;
    if !try_enqueue_reply(
        reply_tx,
        Bytes::from(encode_event_json(r#"{"type":"session_revoked"}"#)),
    ) {
        return false;
    }
    guard.try_acquire_anon_slot()
}

/// WS 個別送信先の登録と直後のセッション再検証結果
pub(super) enum WsSenderVerifyOutcome {
    Authenticated(crate::state::WsSenderHandle),
    Revoked,
    Abort,
}

/// 個別送信先を登録し、登録競合時のセッション再検証を行う。
/// 再検証で DB 障害が発生した場合は失効と断定せず、送信先とユーザー枠を解放して初期化を中止する。
#[allow(clippy::too_many_arguments)]
pub(super) async fn register_and_verify_ws_sender(
    state: &Arc<AppState>,
    guard: &mut WsConnectionGuard,
    session_token: &mut Option<String>,
    active_user_id: &mut Option<i64>,
    expected_uid: i64,
    tok: String,
    exp: i64,
    last_checked_epoch: u64,
    direct_tx: mpsc::Sender<Bytes>,
    direct_rx: &mut mpsc::Receiver<Bytes>,
    direct_overflowed: &Arc<AtomicBool>,
    direct_overflow_notify: &Arc<Notify>,
    reply_tx: &mpsc::Sender<Bytes>,
) -> WsSenderVerifyOutcome {
    guard.session_token = Some(tok.clone());
    let sender_handle = state.register_ws_user_sender_tracked(
        expected_uid,
        tok.clone(),
        exp,
        direct_tx,
        Arc::clone(direct_overflowed),
        Arc::clone(direct_overflow_notify),
    );
    guard.conn_id = Some(sender_handle.conn_id);
    guard.suppress_disconnect_record =
        Some(Arc::clone(&sender_handle.suppress_disconnect_record));

    // 登録前に失効が競合した場合だけ再照会する。自然失効は世代番号に反映されない。
    let same_user = if state.current_session_cache_epoch() != last_checked_epoch
        && sender_handle.can_send_direct(Utc::now().timestamp())
    {
        match state.try_resolve_active_user_session(&tok).await {
            Ok(user) => user == Some(expected_uid),
            Err(e) => {
                // DB 一時障害を失効と断定せず、認証未確認の送信先を残さないよう初期化を中止して再接続に委ねる
                tracing::warn!(
                    "WS登録直後のセッション再検証に失敗したため初期化を中止します: {}",
                    e
                );
                guard.release_user_slot();
                *session_token = None;
                *active_user_id = None;
                discard_pending_direct_events(direct_rx, direct_overflowed);
                return WsSenderVerifyOutcome::Abort;
            }
        }
    } else {
        true
    };
    // 初期情報の取得や再照会中の失効も、認証済みの接続完了を通知する前に反映する。
    if !same_user || !sender_handle.can_send_direct(Utc::now().timestamp()) {
        let keep_open = revoke_ws_session(guard, session_token, active_user_id, reply_tx);
        discard_pending_direct_events(direct_rx, direct_overflowed);
        return if keep_open {
            WsSenderVerifyOutcome::Revoked
        } else {
            WsSenderVerifyOutcome::Abort
        };
    }

    let logout_id = auth::hash_session_token(&format!("logout:{tok}"));
    let ready_json = serde_json::json!({
        "type": "ws_session_ready",
        "conn_id": sender_handle.conn_id,
        "bulk_reinforce": true,
        "user_id": expected_uid,
        "logout_id": logout_id,
    })
    .to_string();
    if !try_enqueue_reply(&reply_tx, Bytes::from(encode_event_json(&ready_json))) {
        guard.release_user_slot();
        *session_token = None;
        *active_user_id = None;
        discard_pending_direct_events(direct_rx, direct_overflowed);
        return WsSenderVerifyOutcome::Abort;
    }

    WsSenderVerifyOutcome::Authenticated(sender_handle)
}

/// クライアント応答専用チャネルへノンブロッキングで投入し、満杯または閉鎖時は false を返す
pub(super) fn try_enqueue_reply(reply_tx: &mpsc::Sender<Bytes>, payload: Bytes) -> bool {
    match reply_tx.try_send(payload) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) => {
            tracing::warn!("WebSocket 応答送信チャネルが満杯のため接続を切断します");
            false
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

mod sender;

// 定期照会より先に期限が来る接続は、その時点で認証枠を解放する。
pub(super) fn session_check_delay(expiry: Option<i64>, now: chrono::DateTime<Utc>) -> Duration {
    const INTERVAL: Duration = Duration::from_secs(30);
    let Some(deadline) = expiry.and_then(|exp| chrono::DateTime::from_timestamp(exp, 0)) else {
        return INTERVAL;
    };
    (deadline - now).to_std().unwrap_or_default().min(INTERVAL)
}

pub(super) async fn run_connection(
    deadline: TokioInstant,
    socket_rx: oneshot::Receiver<WebSocket>,
    guard: WsConnectionGuard,
    token: Option<String>,
    user_id: Option<i64>,
) {
    let Ok(Ok(socket)) = timeout_at(deadline, socket_rx).await else {
        return;
    };
    let (ready_tx, ready_rx) = oneshot::channel();
    let connection = handle_socket(socket, token, user_id, guard, ready_tx);
    tokio::pin!(connection);
    // 初期化中だけ期限を監視する。期限切れなら接続とガードをまとめて破棄する。
    tokio::select! {
        biased;
        result = timeout_at(deadline, ready_rx) => {
            if let Ok(Ok(())) = result {
                connection.await;
            }
        }
        _ = &mut connection => {}
    }
}

/// 接続が保持中の未終了バッチ `(user_id, conn_id, batch_id)` を `AppState` へ同期し、ドロップ時に確実に解除するガード
struct ActiveBatchTracker {
    state: Arc<AppState>,
    conn_id: u64,
    current: Option<(i64, u32)>,
}

impl ActiveBatchTracker {
    fn new(state: Arc<AppState>, conn_id: u64) -> Self {
        Self { state, conn_id, current: None }
    }

    fn sync(
        &mut self,
        end_ctx: &Option<ActiveBatchEndContext>,
        discount: &Option<BatchEncirclementDiscountState>,
    ) {
        let next = end_ctx
            .as_ref()
            .map(|c| (c.user_id, c.batch_id))
            .or_else(|| discount.as_ref().map(|d| (d.user_id, d.batch_id)));
        if self.current == next {
            return;
        }
        if let Some((uid, bid)) = self.current.take() {
            self.state.unmark_active_discount_batch(uid, self.conn_id, bid);
        }
        if let Some((uid, bid)) = next {
            self.state.mark_active_discount_batch(uid, self.conn_id, bid);
            self.current = Some((uid, bid));
        }
    }
}

impl Drop for ActiveBatchTracker {
    fn drop(&mut self) {
        if let Some((uid, bid)) = self.current.take() {
            self.state.unmark_active_discount_batch(uid, self.conn_id, bid);
        }
    }
}

async fn handle_socket(
    socket: WebSocket,
    mut session_token: Option<String>,
    user_id: Option<i64>,
    mut guard: WsConnectionGuard,
    ready: oneshot::Sender<()>,
) {
    let state = Arc::clone(&guard.state);
    let ip = guard.ip.clone();
    guard.mark_connected();
    let (ws_sender, mut ws_receiver) = socket.split();
    let (direct_tx, mut direct_rx) = mpsc::channel::<Bytes>(128);
    let (reply_tx, reply_rx) = mpsc::channel::<Bytes>(64);
    let (origin_ack_tx, origin_ack_rx) = mpsc::channel::<Bytes>(32);
    let direct_overflowed = Arc::new(AtomicBool::new(false));
    let direct_overflow_notify = Arc::new(Notify::new());
    let shutdown_rx = state.subscribe_shutdown();

    // ハンドシェイクからアップグレード完了までの TOCTOU を防ぐためセッション有効性と有効期限を再検証する
    let last_checked_epoch = state.current_session_cache_epoch();
    let mut active_user_id: Option<i64> = None;
    let mut active_session_exp: Option<i64> = None;
    if let Some(expected_uid) = user_id {
        let Some(tok) = session_token.as_deref() else { return };
        match state.try_resolve_active_user_session_with_expiry(tok).await {
            Ok(Some((uid, exp))) if uid == expected_uid => {
                active_user_id = Some(uid);
                active_session_exp = Some(exp);
            }
            Ok(_) => {
                if !revoke_ws_session(&mut guard, &mut session_token, &mut active_user_id, &reply_tx) {
                    return;
                }
            }
            Err(e) => {
                // 一時障害を失効と誤通知せず、再接続で再検証する。
                tracing::warn!("WS接続時のセッション再検証に失敗しました: {}", e);
                return;
            }
        }
    }

    // DB から最新 AP を取得する前にブロードキャストを購読し、取得中のティック更新イベントを取りこぼさないようにする
    let mut bcast_event_rx = state.broadcast_tx.subscribe();
    let mut bcast_diff_rx = state.broadcast_diff_tx.subscribe();
    let known_faction_id = std::sync::atomic::AtomicU16::new(0);
    let legacy_resync_close = AtomicBool::new(false);

    let mut direct_session = None;
    let mut active_revoked_flag = Arc::new(AtomicBool::new(false));
    let mut active_revoked_notify = Arc::new(Notify::new());
    if let (Some(expected_uid), Some(tok), Some(exp)) =
        (active_user_id, session_token.clone(), active_session_exp)
    {
        match register_and_verify_ws_sender(
            &state,
            &mut guard,
            &mut session_token,
            &mut active_user_id,
            expected_uid,
            tok,
            exp,
            last_checked_epoch,
            direct_tx.clone(),
            &mut direct_rx,
            &direct_overflowed,
            &direct_overflow_notify,
            &reply_tx,
        )
        .await
        {
            WsSenderVerifyOutcome::Authenticated(sender_handle) => {
                active_revoked_flag = Arc::clone(&sender_handle.revoked);
                active_revoked_notify = Arc::clone(&sender_handle.revoked_notify);
                direct_session = Some(sender_handle);
            }
            WsSenderVerifyOutcome::Revoked => {}
            WsSenderVerifyOutcome::Abort => {
                return;
            }
        }
    }
    // 未ログイン・失効時も物理接続ごとに本人・セッション照合情報（null）を通知する
    // （認証成功時は register_and_verify_ws_sender 内で送出済み）
    if direct_session.is_none() {
        let ws_session_ready_json = serde_json::json!({
            "type": "ws_session_ready",
            "conn_id": serde_json::Value::Null,
            "user_id": serde_json::Value::Null,
            "logout_id": serde_json::Value::Null,
        })
        .to_string();
        if !try_enqueue_reply(&reply_tx, Bytes::from(encode_event_json(&ws_session_ready_json))) {
            return;
        }
    }
    if active_user_id.is_some() {
        guard.mark_user_online();
    }

    // 全 DB await 完了後・init_sync 生成直前に古い tick_sync を除去し、新旧逆転を防ぐ
    let (mut pre_queued_bcast, _tick_drained) = drain_pre_queued_broadcast(
        &mut bcast_event_rx,
        &state.broadcast_tx,
        &mut bcast_diff_rx,
        &state.broadcast_diff_tx,
        &state.ws_broadcast_lag_count,
        &state.ws_broadcast_event_lag_count,
    );

    let now = Utc::now();
    let phase = state.phase_at(now).as_u8();
    let tick = state.tick_number_at(now);
    let next_refill = state.next_refill_unix_at(now);
    let season = state.current_season_id();
    // 個別通知登録後に一貫した (AP, faction_id, ap_version) を読み取り、
    // 版を持たない tick_sync ではなく版付き ap_synced で初回残高を同期して巻き戻りを防ぐ。
    if direct_session.is_some() {
        if let Some(uid) = active_user_id {
            let (ap, fid, ap_version) = read_consistent_user_init(&state, uid).await;
            known_faction_id.store(fid, Ordering::Release);
            if ap != AP_UNCHANGED {
                let frame = encode_event_json(&format!(
                    r#"{{"type":"ap_synced","ap":{ap},"ap_version":{ap_version}}}"#
                ));
                pre_queued_bcast.insert(0, Bytes::from(frame));
            }
        }
    }
    let init_sync = encode_tick_sync(phase, tick, AP_UNCHANGED, next_refill, season);
    let init_online = Bytes::from(encode_online_users_event(state.initial_online_user_count()));

    // 送信タスク（ダイレクト応答 + 全体ブロードキャストを合流、無通信時は Ping 送信、シャットダウン時は Close 送信）
    let sender = sender::SocketSender {
        ws_sender,
        send_state: Arc::clone(&state),
        direct_session,
        send_overflowed: Arc::clone(&direct_overflowed),
        send_overflow_notify: Arc::clone(&direct_overflow_notify),
        shutdown_rx,
        reply_rx,
        origin_ack_rx,
        direct_rx,
        bcast_event_rx,
        bcast_diff_rx,
    };
    let _ = ready.send(());
    let mut send_task = tokio::spawn(sender.run(init_sync, pre_queued_bcast, init_online));

    // PING スロットリング用の最終受信時刻
    let mut last_ping_at: Option<Instant> = None;
    // 連続無効・未知フレームの上限カウント（過負荷・タイムアウト延長攻撃防止）
    const MAX_INVALID_WS_FRAMES: u32 = 20;
    let mut invalid_frame_count: u32 = 0;
    // 制御フレームを含む1秒あたりの総受信フレーム上限（Ping / 空振り BatchEnd 連打による負荷防止）
    const BASE_WS_FRAMES_PER_SEC: u32 = 120;
    let mut frame_window_start = Instant::now();
    let mut frame_window_count: u32 = 0;
    let session_check = tokio::time::sleep(session_check_delay(active_session_exp, Utc::now()));
    tokio::pin!(session_check);
    // 自接続のみを対象とするセッション失効の即時通知待機
    let revoked_notified = active_revoked_notify.notified();
    tokio::pin!(revoked_notified);
    // 65秒無通信タイムアウト用の期限（セッション検証タイマー発火ではリセットしない）
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(65);

    // 受信ループ（send_task 終了、65秒無通信タイムアウト、または受信終了で即座に終了する）
    let mut active_batch: Option<ActivePaintBatch> = None;
    let mut active_batch_discount: Option<BatchEncirclementDiscountState> = None;
    let mut active_batch_end_ctx: Option<ActiveBatchEndContext> = None;
    let mut active_batch_tracker =
        ActiveBatchTracker::new(Arc::clone(&state), guard.conn_id.unwrap_or(0));
    let mut other_tab_ap_sync = OtherTabApSyncCoalescer::default();
    loop {
        revoked_notified.as_mut().enable();
        if session_token.is_some() && active_revoked_flag.load(Ordering::Acquire) {
            let keep_open = finish_revoked_session(
                &state, &mut active_batch, &mut active_batch_discount, &mut active_batch_end_ctx,
                &mut guard, &mut session_token, &mut active_user_id, &reply_tx, &active_revoked_flag,
            ).await;
            active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
            if !keep_open {
                break;
            }
        }

        let next_flush = next_batch_flush_deadline(
            &active_batch,
            &active_batch_discount,
            &active_batch_end_ctx,
        );
        let next_ap_sync = other_tab_ap_sync.next_deadline();
        let next_timer = match (next_flush, next_ap_sync) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let has_idle_flush_target = next_timer.is_some();
        let batch_flush_deadline = next_timer.unwrap_or_else(tokio::time::Instant::now);

        let next_msg = tokio::select! {
            _ = &mut send_task => break,
            _ = &mut revoked_notified, if session_token.is_some() => {
                revoked_notified.set(active_revoked_notify.notified());
                revoked_notified.as_mut().enable();
                if active_revoked_flag.load(Ordering::Acquire) {
                    let keep_open = finish_revoked_session(
                        &state, &mut active_batch, &mut active_batch_discount, &mut active_batch_end_ctx,
                        &mut guard, &mut session_token, &mut active_user_id, &reply_tx, &active_revoked_flag,
                    ).await;
                    active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
                    if !keep_open {
                        break;
                    }
                }
                continue;
            }
            _ = &mut session_check, if session_token.is_some() => {
                // 既知の期限には DB の応答を待たずに失効させる。
                let revoke_now = if active_revoked_flag.load(Ordering::Acquire)
                    || active_session_exp.is_some_and(|exp| exp <= Utc::now().timestamp())
                {
                    true
                } else {
                    match (session_token.as_deref(), active_user_id) {
                        (Some(tok), Some(expected_uid)) => {
                            match state.try_resolve_active_user_session(tok).await {
                                Ok(res) => res != Some(expected_uid),
                                Err(e) => {
                                    tracing::warn!(
                                        "WS定期セッション検証でDB一時エラーが発生したため次回へ見送ります: {}",
                                        e
                                    );
                                    false
                                }
                            }
                        }
                        _ => true,
                    }
                };
                if revoke_now {
                    // ログアウト・有効期限切れ等を検知した時点で個別送信チャネルと接続枠を即時解除する
                    let keep_open = finish_revoked_session(
                        &state, &mut active_batch, &mut active_batch_discount, &mut active_batch_end_ctx,
                        &mut guard, &mut session_token, &mut active_user_id, &reply_tx, &active_revoked_flag,
                    ).await;
                    active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
                    if !keep_open {
                        break;
                    }
                } else {
                    let delay = session_check_delay(active_session_exp, Utc::now());
                    session_check.as_mut().reset(TokioInstant::now() + delay);
                }
                continue;
            }
            _ = tokio::time::sleep_until(batch_flush_deadline), if has_idle_flush_target => {
                let now = tokio::time::Instant::now();
                handle_idle_batch_flush(
                    &state,
                    now,
                    &mut active_batch,
                    &mut active_batch_discount,
                    &mut active_batch_end_ctx,
                )
                .await;
                other_tab_ap_sync.flush_if_due(&state, guard.conn_id, now);
                active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
                continue;
            }
            res = tokio::time::timeout_at(idle_deadline, ws_receiver.next()) => {
                match res {
                    Ok(msg) => msg,
                    Err(_) => break,
                }
            }
        };
        let Some(Ok(msg)) = next_msg else {
            break;
        };
        let frame_now = Instant::now();
        if frame_now.duration_since(frame_window_start) >= Duration::from_secs(1) {
            frame_window_start = frame_now;
            frame_window_count = 1;
        } else {
            frame_window_count = frame_window_count.saturating_add(1);
            if frame_window_count > BASE_WS_FRAMES_PER_SEC {
                let rules = state.current_game_rules();
                // 初期バーストと窓内の補充、制御フレームの余裕を含める。
                let limit = u32::from(rules.paint_burst.max(rules.recolor_burst))
                    + u32::from(rules.paint_max_per_sec.max(rules.recolor_max_per_sec))
                    + 40;
                if frame_window_count > limit {
                    break;
                }
            }
        }
        match msg {
            Message::Binary(data) => {
                if data.is_empty() {
                    invalid_frame_count += 1;
                    if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                        break;
                    }
                    continue;
                }
                match data[0] {
                    OP_CLIENT_PING => {
                        if data.len() != 1 {
                            invalid_frame_count += 1;
                            if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                                break;
                            }
                            continue;
                        }
                        // 前回 PING から 2 秒未満の場合は無視して負荷を抑制する
                        let now = Instant::now();
                        if last_ping_at
                            .map(|prev| now.duration_since(prev) < Duration::from_secs(2))
                            .unwrap_or(false)
                        {
                            continue;
                        }
                        last_ping_at = Some(now);
                        invalid_frame_count = 0;
                        idle_deadline = tokio::time::Instant::now() + Duration::from_secs(65);
                        // 自接続が失効済みであれば即座に認証枠を解放し session_revoked を通知する
                        if session_token.is_some() && active_revoked_flag.load(Ordering::Acquire) {
                            if !finish_revoked_session(
                                &state, &mut active_batch, &mut active_batch_discount, &mut active_batch_end_ctx,
                                &mut guard, &mut session_token, &mut active_user_id, &reply_tx, &active_revoked_flag,
                            ).await {
                                break;
                            }
                        }
                        if !try_enqueue_reply(&reply_tx, Bytes::from_static(&[OP_SERVER_PONG])) {
                            break;
                        }
                    }
                    OP_CLIENT_ACTION | OP_CLIENT_BATCH_ACTION => {
                        let is_batch = data[0] == OP_CLIENT_BATCH_ACTION;
                        // デコードや DB セッション解決の前に IP レートリミットを検証し、不正バイナリ連打も即拒否する
                        // 通常塗りと色変更の設定が互いに干渉しないよう、大きい方のバースト・秒間上限を適用する
                        let rules_cfg = state.current_game_rules();
                        let action_ip_burst =
                            rules_cfg.paint_burst.max(rules_cfg.recolor_burst) as f64;
                        let action_ip_rate =
                            rules_cfg.paint_max_per_sec.max(rules_cfg.recolor_max_per_sec) as f64;
                        if !state.action_ip_limiter.check_and_consume_with_rate(
                            &ip,
                            action_ip_burst,
                            action_ip_rate,
                        ) {
                            if !try_enqueue_reply(
                                &reply_tx,
                                Bytes::from(encode_action_result(
                                    STATUS_ERROR,
                                    AP_UNCHANGED,
                                    0,
                                    0,
                                    "操作が速すぎます。少し待ってから再試行してください",
                                )),
                            ) {
                                break;
                            }
                            continue;
                        }
                        let decoded: Option<(ClientActionMsg, Option<u32>)> = if is_batch {
                            ClientBatchActionMsg::decode(&data).map(|b| (b.action, Some(b.batch_id)))
                        } else {
                            ClientActionMsg::decode(&data).map(|a| (a, None))
                        };
                        let Some((action, batch_id_opt)) = decoded else {
                            invalid_frame_count += 1;
                            if !try_enqueue_reply(
                                &reply_tx,
                                Bytes::from(encode_action_result(
                                    STATUS_ERROR,
                                    AP_UNCHANGED,
                                    0,
                                    0,
                                    "不正なバイナリ形式",
                                )),
                            ) {
                                break;
                            }
                            if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                                break;
                            }
                            continue;
                        };
                        invalid_frame_count = 0;
                        idle_deadline = tokio::time::Instant::now() + Duration::from_secs(65);
                        // アクション実行ごとにセッションの有効性を再検証する（DB一時エラー時は失効せず一時エラー応答で接続維持）
                        let check_res = if active_revoked_flag.load(Ordering::Acquire) {
                            Ok(None)
                        } else {
                            match session_token.as_deref() {
                                Some(tok) => state.try_resolve_active_user_session(tok).await,
                                None => Ok(None),
                            }
                        };
                        let resolved_uid = match check_res {
                            Ok(res) => res,
                            Err(e) => {
                                tracing::warn!(
                                    "WSアクション時のセッション検証でDB一時エラーが発生しました: {}",
                                    e
                                );
                                if !try_enqueue_reply(
                                    &reply_tx,
                                    Bytes::from(encode_action_result(
                                        STATUS_ERROR,
                                        AP_UNCHANGED,
                                        0,
                                        0,
                                        "一時的なエラーが発生しました。しばらくしてから再試行してください",
                                    )),
                                ) {
                                    break;
                                }
                                continue;
                            }
                        };
                        let valid_uid = match (resolved_uid, active_user_id) {
                            (Some(uid), Some(expected_uid)) if uid == expected_uid => Some(uid),
                            _ => None,
                        };
                        let Some(uid) = valid_uid else {
                            if !finish_revoked_session(
                                &state, &mut active_batch, &mut active_batch_discount, &mut active_batch_end_ctx,
                                &mut guard, &mut session_token, &mut active_user_id, &reply_tx, &active_revoked_flag,
                            ).await {
                                break;
                            }
                            if !try_enqueue_reply(
                                &reply_tx,
                                Bytes::from(encode_action_result(
                                    STATUS_ERROR,
                                    AP_UNCHANGED,
                                    0,
                                    0,
                                    "操作にはログインが必要です",
                                )),
                            ) {
                                break;
                            }
                            continue;
                        };
                        let action_ctx = session_token.as_deref().map(|tok| ActionSessionContext {
                            session_token: tok,
                            revoked_flag: &active_revoked_flag,
                            expected_season_id: state.current_season_id(),
                            expected_map_generation: state.map_generation.load(Ordering::Acquire),
                            known_faction_id: Some(&known_faction_id),
                            legacy_resync_close: Some(&legacy_resync_close),
                        });
                        let reply = if let Some(batch_id) = batch_id_opt {
                            if active_batch_end_ctx
                                .as_ref()
                                .is_some_and(|c| c.batch_id != batch_id || c.user_id != uid)
                            {
                                active_batch_end_ctx = None;
                            }
                            if active_batch
                                .as_ref()
                                .is_some_and(|b| b.batch_id != batch_id || b.user_id != uid)
                            {
                                flush_active_batch(&state, &mut active_batch).await;
                            }
                            if active_batch_discount.as_ref().is_some_and(|s| {
                                s.batch_id != batch_id
                                    || s.user_id != uid
                                    || s.is_idle_expired(BATCH_FLUSH_IDLE_TIMEOUT)
                            }) {
                                if let Some(ended) = active_batch_discount.take() {
                                    super::action::paint::record_batch_discount_rounding_debt(
                                        &state, &ended,
                                    );
                                }
                            }
                            let segment_id = active_batch
                                .as_ref()
                                .map(|b| b.segment_id.clone())
                                .unwrap_or_else(super::batch_log::next_batch_segment_id);
                            let (reply, deferred) = process_cell_action_batch_with_segment(
                                &state,
                                &ip,
                                uid,
                                action,
                                false,
                                batch_id,
                                Some(segment_id),
                                &mut active_batch_discount,
                                action_ctx,
                            )
                            .await;
                            if let Some(log) = deferred {
                                active_batch_end_ctx = ActiveBatchEndContext::from_log(batch_id, &log);
                                let should_flush_prev = active_batch
                                    .as_ref()
                                    .is_some_and(|b| !b.matches_context(batch_id, &log));
                                if should_flush_prev {
                                    flush_active_batch(&state, &mut active_batch).await;
                                }
                                if let Some(batch) = active_batch.as_mut() {
                                    batch.push(log);
                                } else {
                                    active_batch = Some(ActivePaintBatch::from_first(batch_id, log));
                                }
                                if active_batch.as_ref().is_some_and(|b| {
                                    b.cells.len() >= MAX_BATCH_LOG_CELLS || b.is_max_age_reached()
                                }) {
                                    flush_active_batch(&state, &mut active_batch).await;
                                }
                            } else if let Some(disc) = active_batch_discount.as_ref() {
                                if disc.batch_id == batch_id && disc.user_id == uid {
                                    active_batch_end_ctx = Some(ActiveBatchEndContext {
                                        batch_id: disc.batch_id,
                                        user_id: disc.user_id,
                                        faction_id: disc.faction_id,
                                        season_id: disc.season_id,
                                        map_generation: disc.map_generation,
                                        last_updated_at: disc.last_updated_at,
                                    });
                                }
                            }
                            reply
                        } else {
                            active_batch_end_ctx = None;
                            flush_active_batch(&state, &mut active_batch).await;
                            if let Some(ended) = active_batch_discount.take() {
                                super::action::paint::record_batch_discount_rounding_debt(
                                    &state, &ended,
                                );
                            }
                            process_cell_action_inner(&state, &ip, uid, action, false, action_ctx).await
                        };
                        active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
                        other_tab_ap_sync.on_action_reply(&state, uid, guard.conn_id, &reply);
                        if !try_enqueue_reply(&reply_tx, Bytes::from(reply)) {
                            break;
                        }
                        if legacy_resync_close.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    OP_CLIENT_BATCH_END => {
                        let Some(end_msg) = ClientBatchEndMsg::decode(&data) else {
                            invalid_frame_count += 1;
                            if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                                break;
                            }
                            continue;
                        };
                        let ack_tx_opt = if session_token.is_some()
                            && !active_revoked_flag.load(Ordering::Acquire)
                        {
                            Some(&origin_ack_tx)
                        } else {
                            None
                        };
                        let outcome = finish_client_batch_end(
                            &state,
                            end_msg.batch_id,
                            &mut active_batch,
                            &mut active_batch_discount,
                            &mut active_batch_end_ctx,
                            ack_tx_opt,
                        )
                        .await;
                        active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
                        other_tab_ap_sync.flush_now(&state, guard.conn_id);
                        match outcome {
                            BatchEndOutcome::Handled => {
                                invalid_frame_count = 0;
                                idle_deadline =
                                    tokio::time::Instant::now() + Duration::from_secs(65);
                            }
                            BatchEndOutcome::AckOverflow => {
                                invalid_frame_count = 0;
                                idle_deadline =
                                    tokio::time::Instant::now() + Duration::from_secs(65);
                                direct_overflowed.store(true, Ordering::Release);
                                direct_overflow_notify.notify_one();
                            }
                            BatchEndOutcome::AckClosed => break,
                            BatchEndOutcome::Unmatched => {}
                        }
                    }
                    _ => {
                        invalid_frame_count += 1;
                        if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                            break;
                        }
                    }
                }
            }
            Message::Ping(_) | Message::Pong(_) => {
                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(65);
            }
            Message::Close(_) => break,
            Message::Text(_) => {
                invalid_frame_count += 1;
                if invalid_frame_count >= MAX_INVALID_WS_FRAMES {
                    break;
                }
            }
        }
    }

    if legacy_resync_close.load(Ordering::Acquire) {
        // 旧タブの所属変更による切断時は、キュー済みの拒否応答と Close フレームを上限付きでフラッシュしてから閉じる
        drop(reply_tx);
        if tokio::time::timeout(Duration::from_secs(1), &mut send_task)
            .await
            .is_err()
        {
            send_task.abort();
        }
    } else {
        send_task.abort();
    }
    other_tab_ap_sync.flush_now(&state, guard.conn_id);
    if let Some(ended) = active_batch_discount.take() {
        super::action::paint::record_batch_discount_rounding_debt(&state, &ended);
    }
    active_batch_end_ctx = None;
    active_batch_tracker.sync(&active_batch_end_ctx, &active_batch_discount);
    drop(active_batch_tracker);
    finalize_connection_batch(guard, &mut active_batch).await;
}

pub(super) async fn finalize_connection_batch(guard: WsConnectionGuard, active_batch: &mut Option<ActivePaintBatch>) {
    let state = guard.state.clone();
    // 接続枠ゼロを観測した停止処理が、履歴確定を追い越さないよう先に登録する。
    let _finalizer = active_batch.as_ref().map(|_| BatchFinalizer::begin(&state));
    drop(guard);
    flush_active_batch(&state, active_batch).await;
}

/// ログイン中ユーザー数の増減をデバウンス集約して全クライアントへブロードキャスト配信するバックグラウンドタスク
pub async fn run_online_users_broadcaster(state: Arc<AppState>, debounce: Duration) {
    let mut shutdown_rx = state.subscribe_shutdown();
    if *shutdown_rx.borrow() {
        return;
    }

    let snapshot_online_users = || -> Vec<i64> {
        let mut ids = state.current_online_user_ids();
        ids.sort_unstable();
        ids
    };

    let mut last_sent = snapshot_online_users();
    state
        .online_users_watch
        .send_replace(Arc::new(last_sent.clone()));
    state
        .online_users_broadcaster_started
        .store(true, Ordering::Release);
    #[cfg(test)]
    state.online_users_debounce_done.notify_waiters();
    let notified = state.online_users_notify.notified();
    tokio::pin!(notified);

    loop {
        notified.as_mut().enable();
        tokio::select! {
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = &mut notified => {}
        }
        if *shutdown_rx.borrow() {
            break;
        }

        // 連続増減やリロードによる一瞬の揺れを吸収するためデバウンス期間だけ集約待機する
        tokio::select! {
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(debounce) => {}
        }
        if *shutdown_rx.borrow() {
            break;
        }

        // 読み取り直前に通知待機を再登録して、読み取り中の変化取りこぼしを防ぎつつスリープ中の多重通知を畳み込む
        notified.set(state.online_users_notify.notified());
        notified.as_mut().enable();

        let current = snapshot_online_users();
        if current != last_sent {
            state.invalidate_online_users_cache();
            state
                .online_users_watch
                .send_replace(Arc::new(current.clone()));
            if current.len() != last_sent.len() {
                state.broadcast_event_frame(encode_online_users_event(current.len()));
            }
            last_sent = current;
        }
        #[cfg(test)]
        {
            state
                .online_users_debounce_cycles
                .fetch_add(1, Ordering::AcqRel);
            state.online_users_debounce_done.notify_waiters();
        }
    }
}

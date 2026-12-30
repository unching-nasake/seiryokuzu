use super::*;

impl AppState {
    /// ユーザー単位の WebSocket 送信チャネルを登録し、接続IDを返す（テスト・簡易登録用）
    #[cfg(test)]
    pub fn register_ws_user_sender(
        &self,
        user_id: i64,
        token: String,
        tx: mpsc::Sender<Bytes>,
    ) -> u64 {
        self.register_ws_user_sender_with_overflow(
            user_id,
            token,
            i64::MAX,
            tx,
            Arc::new(AtomicBool::new(false)),
            Arc::new(Notify::new()),
        )
    }

    /// 溢れ・個別失効監視ハンドル付きのユーザー単位 WebSocket 送信チャネルを登録し、ハンドルを返す
    pub fn register_ws_user_sender_tracked(
        &self,
        user_id: i64,
        token: String,
        expires_at_unix: i64,
        tx: mpsc::Sender<Bytes>,
        overflowed: Arc<AtomicBool>,
        overflow_notify: Arc<Notify>,
    ) -> WsSenderHandle {
        let token = crate::auth::normalize_session_token_key(&token);
        let conn_id = self.ws_conn_seq.fetch_add(1, Ordering::Relaxed);
        let revoked = Arc::new(AtomicBool::new(false));
        let revoked_notify = Arc::new(Notify::new());
        let suppress_disconnect_record = Arc::new(AtomicBool::new(false));
        let token_for_index = token.clone();
        self.ws_user_senders
            .entry(user_id)
            .or_default()
            .push(WsDirectSender {
                conn_id,
                token,
                expires_at_unix,
                tx,
                overflowed,
                overflow_notify,
                revoked: Arc::clone(&revoked),
                revoked_notify: Arc::clone(&revoked_notify),
                suppress_disconnect_record: Arc::clone(&suppress_disconnect_record),
            });
        // 送信チャネル登録後に逆引きインデックスへ追加する（2マップのロック同時保持を回避）
        self.ws_token_index
            .entry(token_for_index)
            .or_default()
            .push((user_id, conn_id));
        WsSenderHandle {
            expires_at_unix,
            conn_id,
            revoked,
            revoked_notify,
            suppress_disconnect_record,
        }
    }

    /// セッション失効後、対象ユーザーの WS 接続枠が非同期に解放されるまで短い上限付きで待機する（ロック外で呼ぶこと）
    pub async fn wait_for_user_ws_slots_released(
        &self,
        user_ids: &[i64],
        timeout: std::time::Duration,
    ) {
        if user_ids
            .iter()
            .all(|uid| !self.ws_user_slots.contains_key(uid))
        {
            return;
        }
        tokio::task::yield_now().await;
        let deadline = tokio::time::Instant::now() + timeout;
        while user_ids
            .iter()
            .any(|uid| self.ws_user_slots.contains_key(uid))
        {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let remain = deadline - now;
            tokio::time::sleep(remain.min(std::time::Duration::from_millis(2))).await;
        }
    }

    /// 溢れ検知フラグ付きのユーザー単位 WebSocket 送信チャネルを登録し、接続IDを返す（テスト用）
    #[cfg(test)]
    pub fn register_ws_user_sender_with_overflow(
        &self,
        user_id: i64,
        token: String,
        expires_at_unix: i64,
        tx: mpsc::Sender<Bytes>,
        overflowed: Arc<AtomicBool>,
        overflow_notify: Arc<Notify>,
    ) -> u64 {
        self.register_ws_user_sender_tracked(
            user_id,
            token,
            expires_at_unix,
            tx,
            overflowed,
            overflow_notify,
        )
        .conn_id
    }

    /// トークン逆引きインデックスから指定 (user_id, conn_id) を除去し、空配列ならキーを削除する
    pub(super) fn remove_ws_token_index_entry(&self, token: &str, user_id: i64, conn_id: u64) {
        let key = crate::auth::normalize_session_token_key(token);
        if let Some(mut targets) = self.ws_token_index.get_mut(&key) {
            targets.retain(|&(uid, cid)| !(uid == user_id && cid == conn_id));
        }
        self.ws_token_index
            .remove_if(&key, |_, targets| targets.is_empty());
    }

    /// ユーザー単位の WebSocket 送信チャネルおよびトークン逆引きインデックスを解除する（競合除去済みの場合は fallback_token でも逆引きを掃除）
    pub fn unregister_ws_user_sender_with_token(
        &self,
        user_id: i64,
        conn_id: u64,
        fallback_token: Option<&str>,
    ) {
        let mut removed_token: Option<String> = None;
        if let Some(mut entry) = self.ws_user_senders.get_mut(&user_id) {
            if let Some(pos) = entry.iter().position(|s| s.conn_id == conn_id) {
                let removed = entry.swap_remove(pos);
                removed_token = Some(removed.token);
            }
        }
        self.ws_user_senders
            .remove_if(&user_id, |_, list| list.is_empty());
        if let Some(token) = removed_token.as_deref().or(fallback_token) {
            self.remove_ws_token_index_entry(token, user_id, conn_id);
        }
    }

    /// ユーザー単位の WebSocket 送信チャネルおよびトークン逆引きインデックスを解除する
    #[cfg(test)]
    pub fn unregister_ws_user_sender(&self, user_id: i64, conn_id: u64) {
        self.unregister_ws_user_sender_with_token(user_id, conn_id, None);
    }

    /// 現行盤面世代でアクティブな WebSocket 接続を持つログイン済みユーザー ID 一覧を返す
    pub fn current_online_user_ids(&self) -> Vec<i64> {
        let cur_mgen = self.map_generation.load(Ordering::Acquire);
        self.ws_user_counts
            .iter()
            .filter_map(|e| {
                let (mgen, uid) = *e.key();
                (mgen == cur_mgen).then_some(uid)
            })
            .collect()
    }

    /// 現在アクティブな WebSocket 接続を持つログイン済みユニークユーザー数を返す
    pub fn online_user_count(&self) -> usize {
        let cur_mgen = self.map_generation.load(Ordering::Acquire);
        self.ws_user_counts
            .iter()
            .filter(|e| e.key().0 == cur_mgen)
            .count()
    }

    /// 接続時の初期配信に使う集約済みのオンラインユーザー数を返す
    pub fn initial_online_user_count(&self) -> usize {
        if self.online_users_broadcaster_started.load(Ordering::Acquire) {
            self.online_users_watch.borrow().len()
        } else {
            self.online_user_count()
        }
    }

    /// ログイン中ユーザー数の増減をデバウンス配信タスクへ通知する
    pub fn notify_online_users_changed(&self) {
        self.online_users_notify.notify_one();
    }

    /// 全クライアントへ重要イベント・制御フレームをゼロコピーでブロードキャストする
    pub fn broadcast_event_frame(&self, payload: Vec<u8>) {
        let _ = self.broadcast_tx.send(Bytes::from(payload));
    }

    /// 確定済みの最終差分版を通知し、別キューからの差分到着と照合できるようにする。
    pub fn broadcast_encirclement_changed(&self) {
        let version = self.snapshot_version.load(std::sync::atomic::Ordering::Acquire);
        self.broadcast_event_frame(crate::protocol::encode_event_json(
            &format!(r#"{{"type":"encirclement_changed","board_version":{version}}}"#),
        ));
    }

    /// 全クライアントへ高頻度盤面差分フレームをゼロコピーでブロードキャストする
    pub fn broadcast_diff_frame(&self, payload: Vec<u8>) {
        let _ = self.broadcast_diff_tx.send(Bytes::from(payload));
    }

    /// 最後に全体通知した (season_id, phase) を記録する
    /// DB 永続化済みのフェーズと通知済みフェーズを同時に記録する
    pub fn record_synced_phase(&self, season_id: i64, phase: SeasonPhase) {
        *self.last_synced_phase.lock() = Some((season_id, phase));
        *self.last_broadcast_phase.lock() = Some((season_id, phase));
    }

    /// WS 通知済みフェーズのみを記録する（DB 永続化済み印は進めない）
    pub fn record_broadcast_phase_only(&self, season_id: i64, phase: SeasonPhase) {
        *self.last_broadcast_phase.lock() = Some((season_id, phase));
    }

    /// 指定 `(season_id, phase)` が既に WS 通知済みか判定する
    pub fn is_phase_already_broadcast(&self, season_id: i64, phase: SeasonPhase) -> bool {
        *self.last_broadcast_phase.lock() == Some((season_id, phase))
    }

    /// DBコミット後に確定したフェーズ遷移を記録し、監視ループの境界追跡へ反映できるようにする
    pub fn record_committed_phase(
        &self,
        season_id: i64,
        phase: SeasonPhase,
        is_auto_schedule: bool,
    ) {
        let mut guard = self.committed_phase_transition.lock();
        guard.0 = guard.0.wrapping_add(1);
        guard.1 = Some((season_id, phase, is_auto_schedule));
    }

    /// 指定の (season_id, phase) が直近で全体同期済みかどうかを返す
    pub fn is_phase_already_synced(&self, season_id: i64, phase: SeasonPhase) -> bool {
        *self.last_synced_phase.lock() == Some((season_id, phase))
    }

    /// action_mutex 保持下で未同期のフェーズ遷移を検証し、行動ログ記録と tick_sync 配信を原子的に行う
    /// DB への行動ログ記録またはコミットに失敗した場合は同期済みへ進めず false を返し、リトライに委ねる
    pub async fn sync_phase_transition_if_needed(&self, now: chrono::DateTime<Utc>) -> bool {
        self.sync_phase(now, true).await
    }

    /// フェーズ移行ログ記録のリトライ上限到達時に、未同期のフェーズ通知と終盤ブースト状態をフォールバック配信する
    pub async fn force_broadcast_phase_sync_if_needed(&self, now: chrono::DateTime<Utc>) -> bool {
        self.sync_phase(now, false).await
    }

    async fn sync_phase(&self, now: chrono::DateTime<Utc>, persist: bool) -> bool {
        let _action_guard = self.action_mutex.lock().await;
        let cur_sid = self.current_season_id();
        let next_phase = self.phase_at(now);
        if self.is_phase_already_synced(cur_sid, next_phase) {
            return false;
        }
        if !persist && self.is_phase_already_broadcast(cur_sid, next_phase) {
            return false;
        }
        let phase_label = match next_phase {
            SeasonPhase::Preparation => "準備",
            SeasonPhase::Active => "開催",
            SeasonPhase::Frozen => "凍結（結果発表）",
        };
        let ap_cfg = self.current_ap_config();
        let was_boost = self.endgame_boost_active.load(Ordering::Acquire);
        let next_boost = self.endgame_boost_with_config_at(now, ap_cfg);
        let effective_max_ap = ap_cfg.effective_bounds(next_boost).0;
        let db_ok = !persist || match begin_immediate(&self.pool).await {
            Ok(mut tx) => async {
                if let Err(e) = insert_player_log(
                    &mut *tx,
                    PlayerLogInput::new(
                        cur_sid,
                        0,
                        "システム",
                        0,
                        "system",
                        &format!("フェーズ移行 → {}", phase_label),
                    ),
                )
                .await
                {
                    tracing::error!("フェーズ移行ログ記録に失敗しました: {}", e);
                    return Err(());
                }
                if !was_boost && next_boost {
                    if let Err(e) = insert_player_log(
                        &mut *tx,
                        PlayerLogInput::new(
                            cur_sid,
                            0,
                            "システム",
                            0,
                            "system",
                            &ap_cfg.endgame_boost_log_summary(),
                        ),
                    )
                    .await
                    {
                        tracing::error!("終盤ブースト発動ログ記録に失敗しました: {}", e);
                        return Err(());
                    }
                }
                if next_boost != was_boost {
                    if let Err(e) = save_setting_in_tx(
                        &mut tx,
                        "endgame_boost_active",
                        if next_boost { "1" } else { "0" },
                    )
                    .await
                    {
                        tracing::error!("終盤ブースト状態保存に失敗しました: {}", e);
                        return Err(());
                    }
                }
                if let Err(e) = save_setting_in_tx(
                    &mut tx,
                    "last_synced_phase",
                    &format_synced_phase_setting(cur_sid, next_phase),
                )
                .await
                {
                    tracing::error!("同期済みフェーズ保存に失敗しました: {}", e);
                    return Err(());
                }
                let recovered = self.prepare_alliance_resume(
                    &mut tx, cur_sid, next_phase, self.tick_number_at(now),
                ).await.map_err(|e| tracing::error!("同盟戦の再開失敗: {e}"))?;
                if let Err(e) = tx.commit().await {
                    tracing::error!("フェーズ移行ログコミットに失敗しました: {}", e);
                    return Err(());
                }
                self.publish_alliance_resume(recovered);
                Ok::<(), ()>(())
            }
            .await
            .is_ok(),
            Err(e) => {
                tracing::error!("フェーズ移行ログTX開始に失敗しました: {}", e);
                false
            }
        };
        if !db_ok {
            return false;
        }
        let already_broadcast = self.is_phase_already_broadcast(cur_sid, next_phase);
        if persist {
            self.endgame_boost_active
                .store(next_boost, Ordering::Release);
            self.record_synced_phase(cur_sid, next_phase);
        } else {
            self.record_broadcast_phase_only(cur_sid, next_phase);
        }
        if !already_broadcast {
            if next_phase == SeasonPhase::Frozen {
                self.invalidate_factions_cache();
            }
            self.broadcast_tick_sync(
                next_phase,
                self.tick_number_at(now),
                AP_UNCHANGED,
                self.next_refill_unix_at(now),
                cur_sid,
            );
        }
        if next_boost != was_boost {
            let boost_event = serde_json::json!({
                "type": "endgame_boost_updated",
                "effective_max_ap": effective_max_ap,
                "endgame_boost": next_boost,
            });
            self.broadcast_event_frame(encode_event_json(&boost_event.to_string()));
        }
        true
    }

    /// フェーズ・ティック同期フレームを全体ブロードキャストする（同期済みフェーズ状態は更新しない）
    pub fn broadcast_tick_sync(
        &self,
        phase: SeasonPhase,
        tick_num: u32,
        ap: u32,
        next_tick_unix: i64,
        season_id: i64,
    ) {
        self.broadcast_event_frame(encode_tick_sync(
            phase.as_u8(),
            tick_num,
            ap,
            next_tick_unix,
            season_id,
        ));
    }

    /// フェーズ遷移に伴うティック同期フレームを全体ブロードキャストし、同期済みフェーズを記録する
    pub fn broadcast_phase_sync(
        &self,
        phase: SeasonPhase,
        tick_num: u32,
        ap: u32,
        next_tick_unix: i64,
        season_id: i64,
    ) {
        self.record_synced_phase(season_id, phase);
        // 凍結移行後はポーリング停止によりクライアントが最終結果を1回だけ取得するため、直前塗りで残ったキャッシュを必ず破棄する
        if phase == SeasonPhase::Frozen {
            self.invalidate_factions_cache();
        }
        self.broadcast_tick_sync(phase, tick_num, ap, next_tick_unix, season_id);
    }

    /// 個別 WS チャネルへ送信し、期限切れ・閉鎖・満杯ドロップ時は false、送信成功時のみ true を返す
    fn try_send_direct(
        user_id: i64,
        sender: &WsDirectSender,
        payload: Bytes,
        now_unix: i64,
        drop_counter: &AtomicU64,
    ) -> bool {
        // TTL 自然失効済みの接続には定期掃除前でも即座に個別イベントを送らない
        if now_unix >= sender.expires_at_unix {
            return false;
        }
        match sender.tx.try_send(payload) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                drop_counter.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    "個別 WebSocket 送信チャネルが満杯のため通知をドロップしました (user_id={}, conn_id={})",
                    user_id,
                    sender.conn_id
                );
                if !sender.overflowed.swap(true, Ordering::AcqRel) {
                    sender.overflow_notify.notify_one();
                }
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// 指定ユーザーに操作元以外の有効な WebSocket 接続が存在するか判定する
    pub fn has_other_user_conns(&self, user_id: i64, exclude_conn_id: Option<u64>) -> bool {
        let now_unix = Utc::now().timestamp();
        self.ws_user_senders.get(&user_id).is_some_and(|entry| {
            entry.value().iter().any(|sender| {
                !exclude_conn_id.is_some_and(|cid| sender.conn_id == cid)
                    && now_unix < sender.expires_at_unix
            })
        })
    }

    /// 指定ユーザーの操作元以外の全有効 WebSocket 接続へイベントペイロードを送信し、配信できた接続数を返す
    pub fn send_event_to_other_user_conns(
        &self,
        user_id: i64,
        exclude_conn_id: Option<u64>,
        payload: Vec<u8>,
    ) -> usize {
        let shared = Bytes::from(payload);
        let now_unix = Utc::now().timestamp();
        let mut delivered = 0usize;
        if let Some(entry) = self.ws_user_senders.get(&user_id) {
            for sender in entry.value() {
                if exclude_conn_id.is_some_and(|cid| sender.conn_id == cid) {
                    continue;
                }
                if Self::try_send_direct(
                    user_id,
                    sender,
                    shared.clone(),
                    now_unix,
                    &self.ws_direct_drop_count,
                ) {
                    delivered += 1;
                }
            }
        }
        delivered
    }

    /// 指定ユーザーの全有効 WebSocket 接続へイベントペイロードを送信し、配信できた接続数を返す
    pub fn send_event_to_user(&self, user_id: i64, payload: Vec<u8>) -> usize {
        let shared = Bytes::from(payload);
        let now_unix = Utc::now().timestamp();
        let mut delivered = 0usize;
        if let Some(entry) = self.ws_user_senders.get(&user_id) {
            for sender in entry.value() {
                if Self::try_send_direct(
                    user_id,
                    sender,
                    shared.clone(),
                    now_unix,
                    &self.ws_direct_drop_count,
                ) {
                    delivered += 1;
                }
            }
        }
        delivered
    }

    /// 複数ユーザーの各有効 WebSocket 接続へイベントペイロードを重複なく送信し、配信できた接続数を返す
    pub fn send_event_to_users(&self, user_ids: &[i64], payload: Vec<u8>) -> usize {
        let shared = Bytes::from(payload);
        let now_unix = Utc::now().timestamp();
        let mut delivered = 0usize;
        let mut seen = HashSet::with_capacity(user_ids.len());
        for &uid in user_ids {
            if seen.insert(uid) {
                if let Some(entry) = self.ws_user_senders.get(&uid) {
                    for sender in entry.value() {
                        if Self::try_send_direct(
                            uid,
                            sender,
                            shared.clone(),
                            now_unix,
                            &self.ws_direct_drop_count,
                        ) {
                            delivered += 1;
                        }
                    }
                }
            }
        }
        delivered
    }
}

use super::*;

impl AppState {
    pub fn mark_active_discount_batch(&self, uid: i64, conn_id: u64, batch_id: u32) {
        if batch_id == 0 {
            return;
        }
        let mut entry = self
            .active_discount_batch_ids
            .entry((uid, conn_id, batch_id))
            .or_insert(0);
        *entry = entry.saturating_add(1);
    }

    pub fn unmark_active_discount_batch(&self, uid: i64, conn_id: u64, batch_id: u32) {
        if batch_id == 0 {
            return;
        }
        self.active_discount_batch_ids
            .remove_if_mut(&(uid, conn_id, batch_id), |_, count| {
                *count = count.saturating_sub(1);
                *count == 0
            });
    }

    pub fn active_discount_batches_for_user(&self, uid: i64) -> Vec<(u64, u32)> {
        let mut pairs: Vec<(u64, u32)> = self
            .active_discount_batch_ids
            .iter()
            .filter_map(|e| {
                if e.key().0 == uid && *e.value() > 0 {
                    Some((e.key().1, e.key().2))
                } else {
                    None
                }
            })
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// 全シーズン用クールダウンマップ・未フラッシュ切断時刻を一括クリアする
    pub fn clear_all_season_cooldowns(&self) {
        self.faction_color_cooldown.clear();
        self.faction_rename_cooldown.clear();
        self.ceasefire_reject_cooldown.clear();
        self.ceasefire_accept_cooldown.clear();
        self.ceasefire_cancel_cooldown.clear();
        self.campaign_ceasefire_reject_cooldown.clear();
        self.campaign_join_request_cooldown.clear();
        self.campaign_ceasefire_cancel_cooldown.clear();
        self.empty_cession_seasons.clear();
        self.cession_hints.lock().clear();
        self.preview_last_paint.clear();
        self.cession_reject_cooldown.clear();
        self.cession_accept_cooldown.clear();
        self.cession_cancel_cooldown.clear();
        self.faction_settings_cooldown.clear();
        self.faction_perm_cooldown.clear();
        self.faction_membership_notify_cooldown.clear();
        self.core_attack_alert_cooldown.clear();
        self.core_attack_db_notify_cooldown.clear();
        self.recolor_log_cooldown.clear();
        self.pending_recolor_logs.lock().clear();
        {
            let _debt_guard = self.batch_discount_debt_lock.write();
            self.batch_discount_rounding_debt.clear();
            self.batch_discount_debt_seq.fetch_add(1, Ordering::AcqRel);
        }
        self.pending_last_disconnected.clear();
        // 盤面公開後に登録済みの新世代の接続情報は残す。
        let season = self.current_season_id();
        let generation = self.map_generation.load(Ordering::Acquire);
        self.pending_client_meta.retain(|_, v| {
            v.season_id == season && v.map_generation == generation
        });
        self.user_ap_sync_versions.clear();
        self.next_global_ap_version();
        self.auto_paint_deferred_user_ids.lock().clear();
        // シーズン切替・マップ再生成で採番リセットされた新エンティティへ旧制限を引き継がないよう ID キーのリミッタを初期化する
        self.account_limiter.clear();
        self.action_account_limiter.clear();
        self.recolor_limiter.clear();
        self.cession_send_limiter.clear();
        self.cession_eval_limiter.clear();
        self.alliance_mutation_limiter.clear();
        self.secede_attempt_limiter.clear();
    }

    /// 滅亡・削除・無人解散した勢力に紐づく各種クールダウンを掃除する
    pub fn clear_faction_cooldowns(&self, faction_id: i64) {
        self.faction_color_cooldown.remove(&faction_id);
        self.faction_rename_cooldown.remove(&faction_id);
        self.faction_settings_cooldown.remove(&faction_id);
        self.ceasefire_reject_cooldown
            .retain(|&(from_fid, to_fid), _| from_fid != faction_id && to_fid != faction_id);
        self.ceasefire_accept_cooldown
            .retain(|&(fa, fb), _| fa != faction_id && fb != faction_id);
        self.ceasefire_cancel_cooldown
            .retain(|&(from_fid, to_fid), _| from_fid != faction_id && to_fid != faction_id);
        self.campaign_ceasefire_reject_cooldown
            .retain(|&(_, fid, other), _| fid != faction_id && other != faction_id);
        self.campaign_join_request_cooldown
            .retain(|&(_, recipient), _| recipient != faction_id);
        self.campaign_ceasefire_cancel_cooldown
            .retain(|&(_, fid, other), _| fid != faction_id && other != faction_id);
        self.cession_reject_cooldown
            .retain(|&(from_fid, to_fid, _), _| from_fid != faction_id && to_fid != faction_id);
        self.cession_accept_cooldown
            .retain(|&(from_fid, to_fid), _| from_fid != faction_id && to_fid != faction_id);
        self.cession_cancel_cooldown
            .retain(|&(from_fid, to_fid, _), _| from_fid != faction_id && to_fid != faction_id);
        self.faction_perm_cooldown
            .retain(|&(fid, _), _| fid != faction_id);
        self.faction_membership_notify_cooldown
            .retain(|&(_, fid, _), _| fid != faction_id);
        if let Ok(fid_u16) = u16::try_from(faction_id) {
            self.core_attack_alert_cooldown
                .retain(|&(d, a), _| d != fid_u16 && a != fid_u16);
            self.core_attack_db_notify_cooldown
                .retain(|&(d, a), _| d != fid_u16 && a != fid_u16);
        }
        self.recolor_log_cooldown
            .retain(|&(_, fid), _| fid != faction_id);
    }

    /// ユーザーの最終切断時刻（UNIX秒）を未フラッシュマップへ記録する（同一シーズン・世代でより新しい時刻のみ保持）
    pub fn record_user_disconnected(
        &self,
        user_id: i64,
        season_id: i64,
        map_generation: u64,
        unix_secs: i64,
    ) {
        if self.current_season_id() != season_id || self.map_generation.load(Ordering::Acquire) != map_generation {
            return;
        }
        self.pending_last_disconnected
            .entry(user_id)
            .and_modify(|v| {
                if v.1 > map_generation {
                    return;
                }
                if v.0 != season_id || v.1 != map_generation {
                    *v = (season_id, map_generation, unix_secs);
                } else if unix_secs > v.2 {
                    v.2 = unix_secs;
                }
            })
            .or_insert((season_id, map_generation, unix_secs));
    }
}

async fn lock_or_shutdown<T, F: std::future::Future<Output = T>>(
    fut: F,
    shutdown_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
    label: &str,
) -> Result<T, String> {
    let Some(rx) = shutdown_rx else {
        return Ok(fut.await);
    };
    if *rx.borrow() {
        return Err(format!("シャットダウン要求により{label}待機を中断しました"));
    }
    tokio::select! {
        biased;
        _ = async {
            while !*rx.borrow() {
                if rx.changed().await.is_err() {
                    break;
                }
            }
        } => Err(format!("シャットダウン要求により{label}待機を中断しました")),
        guard = fut => Ok(guard),
    }
}

impl AppState {
    /// 未フラッシュの最終切断時刻を単一トランザクションで SQLite へ永続化する
    pub async fn flush_pending_last_disconnected(&self) -> Result<usize, String> {
        self.flush_pending_last_disconnected_with_shutdown(None).await
    }

    /// 停止通知を受けて未開始ロック待機を中断しつつ最終切断時刻を保存する
    pub(crate) async fn flush_pending_last_disconnected_with_shutdown(
        &self,
        shutdown_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<usize, String> {
        if self.pending_last_disconnected.is_empty() {
            return Ok(0);
        }
        let _lifecycle_guard = lock_or_shutdown(
            self.season_lifecycle_lock.read(),
            shutdown_rx,
            "最終切断時刻保存",
        )
        .await?;
        let cur_season_id = self.current_season_id();
        let cur_map_gen = self.map_generation.load(Ordering::Acquire);
        let mut stale_entries: Vec<(i64, i64, u64, i64)> = Vec::new();
        let mut snapshot: Vec<(i64, i64)> = Vec::new();
        for e in self.pending_last_disconnected.iter() {
            let uid = *e.key();
            let (sid, mgen, ts) = *e.value();
            if sid == cur_season_id && mgen == cur_map_gen {
                snapshot.push((uid, ts));
            } else {
                stale_entries.push((uid, sid, mgen, ts));
            }
        }
        for (uid, sid, mgen, ts) in stale_entries {
            self.pending_last_disconnected
                .remove_if(&uid, |_, v| *v == (sid, mgen, ts));
        }
        if snapshot.is_empty() {
            return Ok(0);
        }

        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("最終切断時刻保存トランザクション開始失敗: {}", e))?;
        for chunk in snapshot.chunks(200) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE users SET last_disconnected_at = CASE id ",
            );
            for &(uid, ts) in chunk {
                qb.push("WHEN ")
                    .push_bind(uid)
                    .push(" THEN MAX(COALESCE(last_disconnected_at, ")
                    .push_bind(ts)
                    .push("), ")
                    .push_bind(ts)
                    .push(") ");
            }
            qb.push("ELSE last_disconnected_at END WHERE id IN (");
            let mut sep = qb.separated(", ");
            for &(uid, _) in chunk {
                sep.push_bind(uid);
            }
            sep.push_unseparated(")");
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("最終切断時刻バッチ更新失敗: {}", e))?;
        }
        tx.commit()
            .await
            .map_err(|e| format!("最終切断時刻保存コミット失敗: {}", e))?;

        // 保存中に更新されたより新しい切断時刻は消さない
        for &(uid, ts) in &snapshot {
            self.pending_last_disconnected
                .remove_if(&uid, |_, v| v.0 == cur_season_id && v.1 == cur_map_gen && v.2 <= ts);
        }
        Ok(snapshot.len())
    }

    /// ユーザーの最終接続 IP・UA を未フラッシュマップへ記録する
    pub fn record_user_client_meta(
        &self,
        user_id: i64,
        season_id: i64,
        map_generation: u64,
        ip: impl Into<Option<String>>,
        user_agent: Option<String>,
    ) {
        let ip = crate::auth::normalize_recorded_ip(ip.into());
        if ip.is_none() && user_agent.is_none() {
            return;
        }
        // 同一 UID の新世代の登録と照合後の書き込みが交差しないよう、先にエントリを確保する。
        let entry = self.pending_client_meta.entry(user_id);
        if self.current_season_id() != season_id
            || self.map_generation.load(Ordering::Acquire) != map_generation
        {
            return;
        }
        let ip_seq = ip
            .is_some()
            .then(|| self.client_meta_seq.fetch_add(1, Ordering::AcqRel));
        let ua_seq = user_agent
            .is_some()
            .then(|| self.client_meta_seq.fetch_add(1, Ordering::AcqRel));
        entry
            .and_modify(|v| {
                if v.season_id != season_id || v.map_generation != map_generation {
                    *v = PendingClientMeta {
                        season_id,
                        map_generation,
                        ip: ip.clone(),
                        ip_seq: ip_seq.unwrap_or(0),
                        user_agent: user_agent.clone(),
                        ua_seq: ua_seq.unwrap_or(0),
                    };
                } else {
                    if let Some(seq) = ip_seq {
                        v.ip = ip.clone();
                        v.ip_seq = seq;
                    }
                    if let Some(seq) = ua_seq {
                        v.user_agent = crate::auth::merge_user_agent_preserving_ch(
                            v.user_agent.clone(),
                            user_agent.clone(),
                        );
                        v.ua_seq = seq;
                    }
                }
            })
            .or_insert_with(|| PendingClientMeta {
                season_id,
                map_generation,
                ip,
                ip_seq: ip_seq.unwrap_or(0),
                user_agent,
                ua_seq: ua_seq.unwrap_or(0),
            });
    }

    /// 未フラッシュの最終接続 IP・UA を単一トランザクションで SQLite へ永続化する
    pub async fn flush_pending_client_meta(&self) -> Result<usize, String> {
        self.flush_pending_client_meta_with_shutdown(None).await
    }

    /// 停止通知を受けて未開始ロック待機を中断しつつ最終接続 IP・UA を保存する
    pub(crate) async fn flush_pending_client_meta_with_shutdown(
        &self,
        mut shutdown_rx: Option<&mut tokio::sync::watch::Receiver<bool>>,
    ) -> Result<usize, String> {
        if self.pending_client_meta.is_empty() {
            return Ok(0);
        }
        // 定期フラッシュとバックアップ前フラッシュの並列実行による古い値の後勝ち上書き、
        // および管理一覧読み取りとの交差による最新 IP・UA の欠落を防ぐ
        let _flush_guard = lock_or_shutdown(
            self.client_meta_flush_lock.write(),
            shutdown_rx.as_deref_mut(),
            "接続メタ保存ロック",
        )
        .await?;
        if self.pending_client_meta.is_empty() {
            return Ok(0);
        }
        let _lifecycle_guard = lock_or_shutdown(
            self.season_lifecycle_lock.read(),
            shutdown_rx,
            "接続メタ保存",
        )
        .await?;
        let cur_season_id = self.current_season_id();
        let cur_map_gen = self.map_generation.load(Ordering::Acquire);
        let mut stale_entries: Vec<(i64, i64, u64)> = Vec::new();
        let mut snapshot: Vec<(i64, Option<String>, u64, Option<String>, u64)> = Vec::new();
        for e in self.pending_client_meta.iter() {
            let uid = *e.key();
            let v = e.value();
            if v.season_id == cur_season_id && v.map_generation == cur_map_gen {
                snapshot.push((uid, v.ip.clone(), v.ip_seq, v.user_agent.clone(), v.ua_seq));
            } else {
                stale_entries.push((uid, v.season_id, v.map_generation));
            }
        }
        for (uid, sid, mgen) in stale_entries {
            self.pending_client_meta
                .remove_if(&uid, |_, v| v.season_id == sid && v.map_generation == mgen);
        }
        if snapshot.is_empty() {
            return Ok(0);
        }

        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("クライアント接続情報保存トランザクション開始失敗: {}", e))?;
        // IP・UA・WHERE句で最大8バインド/人。SQLiteの999変数制限に収める。
        for chunk in snapshot.chunks(100) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "UPDATE users SET last_ip = CASE id ",
            );
            for (uid, ip, _, _, _) in chunk {
                if let Some(ip_str) = ip {
                    qb.push("WHEN ")
                        .push_bind(*uid)
                        .push(" THEN ")
                        .push_bind(ip_str)
                        .push(" ");
                } else {
                    qb.push("WHEN ")
                        .push_bind(*uid)
                        .push(" THEN last_ip ");
                }
            }
            qb.push("ELSE last_ip END, last_user_agent = CASE id ");
            for (uid, _, _, ua, _) in chunk {
                if let Some(ua_str) = ua {
                    if ua_str.contains(crate::auth::ANDROID_CH_SUFFIX_PREFIX) {
                        qb.push("WHEN ")
                            .push_bind(*uid)
                            .push(" THEN ")
                            .push_bind(ua_str)
                            .push(" ");
                    } else {
                        // WebSocket 接続など CH ヘッダが付かない同一ベース UA 更新で既存の [CH: ...] を消さない
                        qb.push("WHEN ")
                            .push_bind(*uid)
                            .push(" THEN CASE WHEN last_user_agent IS NOT NULL AND instr(last_user_agent, ' [CH: ') > 1 AND (substr(last_user_agent, 1, instr(last_user_agent, ' [CH: ') - 1) = ")
                            .push_bind(ua_str)
                            .push(" OR (length(last_user_agent) = ")
                            .push_bind(crate::auth::MAX_USER_AGENT_CHARS as i64)
                            .push(" AND substr(")
                            .push_bind(ua_str)
                            .push(", 1, instr(last_user_agent, ' [CH: ') - 1) = substr(last_user_agent, 1, instr(last_user_agent, ' [CH: ') - 1))) THEN last_user_agent ELSE ")
                            .push_bind(ua_str)
                            .push(" END ");
                    }
                } else {
                    qb.push("WHEN ")
                        .push_bind(*uid)
                        .push(" THEN last_user_agent ");
                }
            }
            qb.push("ELSE last_user_agent END WHERE id IN (");
            let mut sep = qb.separated(", ");
            for (uid, _, _, _, _) in chunk {
                sep.push_bind(*uid);
            }
            sep.push_unseparated(")");
            // 同梱SQLiteの上限が高い環境でも旧版の変数上限を検証する。
            #[cfg(test)]
            assert!(qb.sql().as_str().matches('?').count() <= 999);
            qb.build()
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("クライアント接続情報バッチ更新失敗: {}", e))?;
        }
        tx.commit()
            .await
            .map_err(|e| format!("クライアント接続情報保存コミット失敗: {}", e))?;

        // 保存中に更新されたより新しい接続情報は同値であっても更新番号で判定して保護する
        for &(uid, ref ip, ip_seq, ref ua, ua_seq) in &snapshot {
            if let dashmap::mapref::entry::Entry::Occupied(mut entry) =
                self.pending_client_meta.entry(uid)
            {
                let cur = entry.get_mut();
                if cur.season_id == cur_season_id && cur.map_generation == cur_map_gen {
                    if ip.is_some() && cur.ip_seq == ip_seq {
                        cur.ip = None;
                    }
                    if ua.is_some() && cur.ua_seq == ua_seq {
                        cur.user_agent = None;
                    }
                    if cur.ip.is_none() && cur.user_agent.is_none() {
                        entry.remove();
                    }
                }
            }
        }
        Ok(snapshot.len())
    }

    /// 逆引き DNS 問い合わせ対象となるグローバル IP かどうかを判定する
    pub fn is_global_reverse_dns_ip(ip: std::net::IpAddr) -> bool {
        crate::push::is_public_ip(ip)
    }

    /// キャッシュ済みの逆引きホスト名を取得する（TTL 内ヒット時のみ Some(Option<String>)）
    pub fn get_cached_reverse_dns(&self, ip: &str) -> Option<Option<String>> {
        const REVERSE_DNS_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
        let entry = self.reverse_dns_cache.get(ip)?;
        if entry.1.elapsed() < REVERSE_DNS_TTL {
            Some(entry.0.clone())
        } else {
            None
        }
    }

    /// IP アドレスをオンデマンドで逆引きし、確定した (ホスト名, キャッシュヒット有無) を返す。
    /// セマフォ待機超過・ブロッキングタスク異常・タイムアウトは一時失敗 (Err) として返しキャッシュしない。
    pub async fn lookup_reverse_dns(
        &self,
        ip: std::net::IpAddr,
    ) -> Result<(Option<String>, bool), &'static str> {
        const REVERSE_DNS_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
        const MAX_REVERSE_DNS_CACHE: usize = 2048;
        const REVERSE_DNS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

        let canonical = ip.to_canonical();
        let key = canonical.to_string();
        if let Some(cached) = self.get_cached_reverse_dns(&key) {
            return Ok((cached, true));
        }
        if !Self::is_global_reverse_dns_ip(canonical) {
            return Ok((None, false));
        }

        let Ok(Ok(permit)) = tokio::time::timeout(
            REVERSE_DNS_TIMEOUT,
            Arc::clone(&self.reverse_dns_sem).acquire_owned(),
        )
        .await
        else {
            return Err("逆引き DNS が混雑しています。しばらくしてから再試行してください");
        };
        // セマフォ待機中に他リクエストが解決済みならキャッシュを返す
        if let Some(cached) = self.get_cached_reverse_dns(&key) {
            return Ok((cached, true));
        }

        let key_for_cmp = key.clone();
        // OS 逆引きスレッドがタイムアウト後も残る間はセマフォを保持し、同時ブロッキングスレッド上限を守る
        let resolved = match tokio::time::timeout(
            REVERSE_DNS_TIMEOUT,
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                dns_lookup::lookup_addr(&canonical)
            }),
        )
        .await
        {
            Ok(Ok(Ok(host))) => {
                let trimmed = host.trim().trim_end_matches('.').to_string();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(&key_for_cmp) {
                    None
                } else {
                    Some(trimmed)
                }
            }
            Ok(Ok(Err(_))) => None,
            // タイムアウトやタスク異常終了は一時失敗のためキャッシュせずエラーを返す
            Err(_) | Ok(Err(_)) => {
                return Err("逆引き DNS がタイムアウトまたは中断しました。再試行してください");
            }
        };

        if self.reverse_dns_cache.len() >= MAX_REVERSE_DNS_CACHE {
            let now = Instant::now();
            self.reverse_dns_cache
                .retain(|_, (_, ts)| now.saturating_duration_since(*ts) < REVERSE_DNS_TTL);
            if self.reverse_dns_cache.len() >= MAX_REVERSE_DNS_CACHE {
                self.reverse_dns_cache.clear();
            }
        }
        self.reverse_dns_cache
            .insert(key, (resolved.clone(), Instant::now()));
        Ok((resolved, false))
    }
}

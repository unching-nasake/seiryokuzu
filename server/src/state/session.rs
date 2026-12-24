use super::*;

// 呼び出し元が session_cache_lock を保持する。マップのロック待ちも終えてから時刻を読む。
pub(super) fn active_cached_session<T: Clone>(
    cache: &DashMap<String, (T, i64)>,
    key: &str,
    now: impl FnOnce() -> i64,
) -> Option<(T, i64)> {
    let entry = cache.get(key)?;
    let (owner, expiry) = entry.value();
    let checked_at = now();
    if *expiry > checked_at {
        return Some((owner.clone(), *expiry));
    }
    drop(entry);
    cache.remove_if(key, |_, (_, expiry)| *expiry <= checked_at);
    None
}

// session_cache_lock の書き込みロック下で、期限切れを除いても満杯なら期限の近い1割だけを退避する。
fn make_session_room<T: Send + Sync>(cache: &DashMap<String, (T, i64)>, key: &str) {
    if cache.len() < MAX_SESSION_CACHE_ENTRIES || cache.contains_key(key) {
        return;
    }
    let now = Utc::now().timestamp();
    cache.retain(|_, (_, exp)| *exp > now);
    if cache.len() < MAX_SESSION_CACHE_ENTRIES {
        return;
    }
    let count = MAX_SESSION_CACHE_ENTRIES / 10;
    let mut expiries: Vec<_> = cache.iter().map(|entry| entry.value().1).collect();
    let cutoff = *expiries.select_nth_unstable(count - 1).1;
    let mut ties = count - expiries.iter().filter(|&&exp| exp < cutoff).count();
    cache.retain(|_, (_, exp)| {
        if *exp == cutoff && ties > 0 {
            ties -= 1;
            return false;
        }
        *exp >= cutoff
    });
}

impl AppState {
    /// 現在のユーザーセッションキャッシュ世代番号を返す
    pub fn current_session_cache_epoch(&self) -> u64 {
        let _guard = self.session_cache_lock.read();
        self.session_cache_epoch.load(Ordering::Acquire)
    }

    /// 現在の管理者セッションキャッシュ世代番号を返す
    pub fn current_admin_session_cache_epoch(&self) -> u64 {
        let _guard = self.session_cache_lock.read();
        *self.admin_session_cache_epoch.borrow()
    }

    /// session_cache_lock 保持中にユーザーセッションをキャッシュへ登録する
    fn cache_user_session_locked(&self, token: String, user_id: i64, expires_at_unix: i64) {
        let token_key = crate::auth::normalize_session_token_key(&token);
        make_session_room(&self.session_cache, &token_key);
        self.session_cache
            .insert(token_key, (user_id, expires_at_unix));
    }

    /// session_cache_lock 保持中に管理者セッションをキャッシュへ登録する
    fn cache_admin_session_locked(&self, token: String, admin_id: String, expires_at_unix: i64) {
        let token_key = crate::auth::normalize_session_token_key(&token);
        make_session_room(&self.admin_session_cache, &token_key);
        self.admin_session_cache
            .insert(token_key, (admin_id, expires_at_unix));
    }

    /// ユーザーセッションをメモリキャッシュに登録する（テスト用）
    #[cfg(test)]
    pub fn cache_user_session(&self, token: String, user_id: i64, expires_at_unix: i64) {
        let _guard = self.session_cache_lock.write();
        self.cache_user_session_locked(token, user_id, expires_at_unix);
    }

    /// 管理者セッションをメモリキャッシュに登録する（テスト用）
    #[cfg(test)]
    pub async fn cache_admin_session(&self, token: String, admin_id: String, expires_at_unix: i64) {
        sqlx::query("INSERT OR IGNORE INTO admin_sessions (token,admin_id,created_at,expires_at_unix)
                     VALUES (?, ?, ?, ?)")
            .bind(crate::auth::normalize_session_token_key(&token)).bind(&admin_id)
            .bind(crate::db::now_rfc3339()).bind(expires_at_unix)
            .execute(&self.pool).await.unwrap();
        let _guard = self.session_cache_lock.write();
        self.cache_admin_session_locked(token, admin_id, expires_at_unix);
    }

    /// 世代番号が expected_epoch と一致する場合のみユーザーセッションを原子的にキャッシュ登録する
    pub fn cache_user_session_if_epoch(
        &self,
        token: String,
        user_id: i64,
        expires_at_unix: i64,
        expected_epoch: u64,
    ) {
        let _guard = self.session_cache_lock.write();
        if self.session_cache_epoch.load(Ordering::Acquire) != expected_epoch {
            return;
        }
        self.cache_user_session_locked(token, user_id, expires_at_unix);
    }

    /// 旧セッションの追い出しと新セッションのキャッシュ登録を単一ロック下で原子的に行う
    pub fn replace_user_session_cache(
        &self,
        evicted_tokens: &[String],
        new_token: String,
        user_id: i64,
        expires_at_unix: i64,
        expected_epoch: u64,
    ) {
        {
            let _guard = self.session_cache_lock.write();
            let epoch_now = self.session_cache_epoch.load(Ordering::Acquire);
            if !evicted_tokens.is_empty() {
                self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
                for tok in evicted_tokens {
                    let key = crate::auth::normalize_session_token_key(tok);
                    self.session_cache.remove(&key);
                }
            }
            if epoch_now == expected_epoch {
                self.cache_user_session_locked(new_token, user_id, expires_at_unix);
            }
        }
        for tok in evicted_tokens {
            let key = crate::auth::normalize_session_token_key(tok);
            self.revoke_ws_senders_for_token(&key);
        }
    }

    /// 世代番号が expected_epoch と一致する場合のみ管理者セッションを原子的にキャッシュ登録する
    pub fn cache_admin_session_if_epoch(
        &self,
        token: String,
        admin_id: String,
        expires_at_unix: i64,
        expected_epoch: u64,
    ) {
        let _guard = self.session_cache_lock.write();
        if *self.admin_session_cache_epoch.borrow() != expected_epoch {
            return;
        }
        self.cache_admin_session_locked(token, admin_id, expires_at_unix);
    }

    /// 旧管理者セッションの追い出しと新管理者セッションのキャッシュ登録を単一ロック下で原子的に行う
    pub fn replace_admin_session_cache(
        &self,
        evicted_tokens: &[String],
        new_token: String,
        admin_id: String,
        expires_at_unix: i64,
        expected_epoch: u64,
    ) {
        let _guard = self.session_cache_lock.write();
        let epoch_now = *self.admin_session_cache_epoch.borrow();
        if !evicted_tokens.is_empty() {
            self.admin_session_cache_epoch.send_modify(|epoch| *epoch += 1);
            for tok in evicted_tokens {
                let key = crate::auth::normalize_session_token_key(tok);
                self.admin_session_cache.remove(&key);
            }
        }
        if epoch_now == expected_epoch {
            self.cache_admin_session_locked(new_token, admin_id, expires_at_unix);
        }
    }

    /// 指定の (user_id, conn_id) 群を ws_user_senders から除去し、対象接続へ個別失効通知を送る
    fn revoke_ws_sender_targets(&self, targets: Vec<(i64, u64)>) -> bool {
        if targets.is_empty() {
            return false;
        }
        let mut to_notify: Vec<(Arc<AtomicBool>, Arc<Notify>)> = Vec::with_capacity(targets.len());
        for (uid, conn_id) in targets {
            if let Some(mut entry) = self.ws_user_senders.get_mut(&uid) {
                if let Some(pos) = entry.iter().position(|s| s.conn_id == conn_id) {
                    let removed = entry.swap_remove(pos);
                    to_notify.push((removed.revoked, removed.revoked_notify));
                }
            }
            self.ws_user_senders
                .remove_if(&uid, |_, list| list.is_empty());
        }
        if to_notify.is_empty() {
            return false;
        }
        for (revoked, notify) in to_notify {
            revoked.store(true, Ordering::Release);
            notify.notify_one();
        }
        true
    }

    /// トークン逆引きインデックスを用いて対象接続を O(1) で特定し、解除と個別通知を行う
    fn revoke_ws_senders_for_token(&self, token: &str) -> bool {
        let key = crate::auth::normalize_session_token_key(token);
        let Some((_, targets)) = self.ws_token_index.remove(&key) else {
            return false;
        };
        self.revoke_ws_sender_targets(targets)
    }

    /// 指定ユーザーセッションをキャッシュから即時失効させ、世代番号と該当トークンの WS 送信チャネルを解除する
    pub fn invalidate_user_session(&self, token: &str) {
        let key = crate::auth::normalize_session_token_key(token);
        {
            let _guard = self.session_cache_lock.write();
            self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
            self.session_cache.remove(&key);
        }
        self.revoke_ws_senders_for_token(&key);
    }

    /// キャッシュまたは WS 送信チャネルに該当トークンが存在する場合のみユーザーセッションを失効させ、実行有無を返す
    pub fn invalidate_user_session_if_present(&self, token: &str) -> bool {
        let key = crate::auth::normalize_session_token_key(token);
        let (removed_cache, ws_targets) = {
            let _guard = self.session_cache_lock.write();
            let removed_cache = self.session_cache.remove(&key).is_some();
            let ws_targets = self
                .ws_token_index
                .remove(&key)
                .map(|(_, v)| v)
                .unwrap_or_default();
            if removed_cache || !ws_targets.is_empty() {
                self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
            }
            (removed_cache, ws_targets)
        };
        let had_ws_targets = !ws_targets.is_empty();
        if removed_cache || had_ws_targets {
            self.revoke_ws_sender_targets(ws_targets);
            // epoch 加算と同時並行で登録完了した同トークンの送信チャネルも確実に除去する
            self.revoke_ws_senders_for_token(&key);
            return true;
        }
        false
    }

    /// 全ユーザーセッションをキャッシュから即時失効させ、世代番号と全 WS 送信チャネルをクリアする
    pub fn invalidate_all_user_sessions(&self) {
        {
            let _guard = self.session_cache_lock.write();
            self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
            self.session_cache.clear();
        }
        self.ws_token_index.clear();
        let user_ids: Vec<i64> = self.ws_user_senders.iter().map(|e| *e.key()).collect();
        for uid in user_ids {
            if let Some((_, senders)) = self.ws_user_senders.remove(&uid) {
                for sender in senders {
                    sender.revoked.store(true, Ordering::Release);
                    sender.revoked_notify.notify_one();
                }
            }
        }
    }

    /// 指定ユーザーの全セッションをキャッシュから即時失効させ、世代番号と該当ユーザーの WS 送信チャネルを解除する
    fn invalidate_user_sessions_by_uid_ex(&self, uid: i64, suppress_disconnect_record: bool) {
        {
            let _guard = self.session_cache_lock.write();
            self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
            self.session_cache.retain(|_, v| v.0 != uid);
        }
        if let Some((_, senders)) = self.ws_user_senders.remove(&uid) {
            for sender in senders {
                self.remove_ws_token_index_entry(&sender.token, uid, sender.conn_id);
                if suppress_disconnect_record {
                    sender
                        .suppress_disconnect_record
                        .store(true, Ordering::Release);
                }
                sender.revoked.store(true, Ordering::Release);
                sender.revoked_notify.notify_one();
            }
        }
    }

    /// 指定ユーザーの全セッションをキャッシュから即時失効させ、世代番号と該当ユーザーの WS 送信チャネルを解除する
    pub fn invalidate_user_sessions_by_uid(&self, uid: i64) {
        self.invalidate_user_sessions_by_uid_ex(uid, false);
    }

    /// 削除済みユーザーの全セッションを即時失効させ、WS 切断時の最終切断時刻再記録を抑止する
    pub fn invalidate_deleted_user_sessions_by_uid(&self, uid: i64) {
        self.invalidate_user_sessions_by_uid_ex(uid, true);
    }

    /// 指定管理者セッションをキャッシュから即時失効させ、世代番号を進める
    pub fn invalidate_admin_session(&self, token: &str) {
        let key = crate::auth::normalize_session_token_key(token);
        let _guard = self.session_cache_lock.write();
        self.admin_session_cache_epoch.send_modify(|epoch| *epoch += 1);
        self.admin_session_cache.remove(&key);
    }

    /// キャッシュに該当トークンが存在する場合のみ管理者セッションを失効させ、実行有無を返す
    pub fn invalidate_admin_session_if_present(&self, token: &str) -> bool {
        let key = crate::auth::normalize_session_token_key(token);
        let _guard = self.session_cache_lock.write();
        if self.admin_session_cache.remove(&key).is_some() {
            self.admin_session_cache_epoch.send_modify(|epoch| *epoch += 1);
            return true;
        }
        false
    }

    /// 期限切れのセッションキャッシュエントリを削除し、削除した一般ユーザートークン一覧を返す
    pub fn cleanup_session_caches(&self) -> Vec<String> {
        let _guard = self.session_cache_lock.write();
        let now = Utc::now().timestamp();
        let mut expired_user_tokens = Vec::new();
        self.session_cache.retain(|tok, (_, exp)| {
            if *exp > now {
                true
            } else {
                expired_user_tokens.push(tok.clone());
                false
            }
        });
        self.admin_session_cache.retain(|_, (_, exp)| *exp > now);
        expired_user_tokens
    }

    /// 期限切れで削除されたユーザートークンの WS 送信チャネルを即時解除し、対象接続のみを起床させる
    pub fn invalidate_expired_user_sessions(&self, expired_tokens: &[String]) {
        if expired_tokens.is_empty() {
            return;
        }
        {
            let _guard = self.session_cache_lock.write();
            self.session_cache_epoch.fetch_add(1, Ordering::AcqRel);
            for tok in expired_tokens {
                let key = crate::auth::normalize_session_token_key(tok);
                self.session_cache.remove(&key);
            }
        }
        for tok in expired_tokens {
            let key = crate::auth::normalize_session_token_key(tok);
            self.revoke_ws_senders_for_token(&key);
        }
    }

    /// ユーザーセッショントークンを検証し、有効であれば `Ok(Some((user_id, expires_at_unix)))`、無効・期限切れなら `Ok(None)`、DB一時エラーなら `Err` を返す
    pub async fn try_resolve_active_user_session_with_expiry(
        &self,
        token: &str,
    ) -> Result<Option<(i64, i64)>, sqlx::Error> {
        self.lookup_user_session(token, true).await
    }

    /// /me や排他ロック内の再検証では失効行の削除も行わない。
    pub async fn try_verify_active_user_session_readonly(
        &self,
        token: &str,
    ) -> Result<Option<i64>, sqlx::Error> {
        self.lookup_user_session(token, false)
            .await
            .map(|session| session.map(|(uid, _)| uid))
    }

    async fn lookup_user_session(
        &self,
        token: &str,
        delete_expired: bool,
    ) -> Result<Option<(i64, i64)>, sqlx::Error> {
        let token_hash = crate::auth::hash_session_token(token);
        let (cached_hit, epoch_before) = {
            let _guard = self.session_cache_lock.read();
            let epoch = self.session_cache_epoch.load(Ordering::Acquire);
            let hit = active_cached_session(&self.session_cache, &token_hash, || Utc::now().timestamp());
            (hit, epoch)
        };
        if cached_hit.is_some() {
            return Ok(cached_hit);
        }

        let Some(row) =
            sqlx::query("SELECT user_id, created_at, expires_at_unix FROM sessions WHERE token = ?")
                .bind(&token_hash)
                .fetch_optional(&self.pool)
                .await?
        else {
            return Ok(None);
        };
        #[cfg(test)]
        {
            let hook = self.session_lookup_hook.lock().take();
            if let Some((fetched, resume)) = hook {
                fetched.notify_one();
                resume.notified().await;
            }
        }
        let Ok(uid) = row.try_get::<i64, _>("user_id") else {
            return Ok(None);
        };
        let created_at = row.try_get("created_at")?;
        let expiry = row.try_get::<Option<i64>, _>("expires_at_unix")?
            .and_then(|stored| crate::auth::effective_user_session_expiry(created_at, stored));
        let Some(expires_at) = expiry.filter(|&exp| exp > Utc::now().timestamp()) else {
            if delete_expired {
                let _ = sqlx::query("DELETE FROM sessions WHERE token = ?")
                    .bind(&token_hash)
                    .execute(&self.pool)
                    .await;
            }
            return Ok(None);
        };
        self.cache_user_session_if_epoch(token_hash, uid, expires_at, epoch_before);
        Ok(Some((uid, expires_at)))
    }

    /// ユーザーセッショントークンを検証し、有効であれば `Ok(Some(user_id))`、無効・期限切れなら `Ok(None)`、DB一時エラーなら `Err` を返す
    pub async fn try_resolve_active_user_session(
        &self,
        token: &str,
    ) -> Result<Option<i64>, sqlx::Error> {
        self.try_resolve_active_user_session_with_expiry(token)
            .await
            .map(|opt| opt.map(|(uid, _)| uid))
    }

    /// テスト用: ユーザーセッショントークンを検証し、有効であれば (user_id, expires_at_unix) を返す
    #[cfg(test)]
    pub async fn resolve_active_user_session_with_expiry(&self, token: &str) -> Option<(i64, i64)> {
        match self.try_resolve_active_user_session_with_expiry(token).await {
            Ok(res) => res,
            Err(e) => {
                tracing::warn!("セッション検証中に DB エラーが発生しました: {}", e);
                None
            }
        }
    }

    /// テスト用: ユーザーセッショントークンを検証し、有効であれば user_id を返す
    #[cfg(test)]
    pub async fn resolve_active_user_session(&self, token: &str) -> Option<i64> {
        self.resolve_active_user_session_with_expiry(token)
            .await
            .map(|(uid, _)| uid)
    }

    /// 監視の試行枠を仮消費するかの判定専用。閲覧の認可には必ず DB 照合を使う。
    pub(crate) fn has_active_cached_admin_session(&self, token_hash: &str) -> bool {
        let _guard = self.session_cache_lock.read();
        active_cached_session(&self.admin_session_cache, token_hash, || Utc::now().timestamp())
            .is_some_and(|(id, _)| id == self.config.admin_id && self.admin_password_hash.is_some())
    }

    /// 管理者セッショントークンを検証し、有効であれば admin_id を返す
    pub async fn resolve_active_admin_session(&self, token: &str) -> Result<Option<String>, sqlx::Error> {
        if self.admin_password_hash.is_none() {
            return Ok(None);
        }
        // キャッシュはレート制限の判定に使い、保護データの認可は毎回 DB で確認する。
        let token_hash = crate::auth::hash_session_token(token);
        let epoch_before = self.current_admin_session_cache_epoch();
        let row = match sqlx::query(
            "SELECT admin_id, expires_at_unix FROM admin_sessions WHERE token = ?",
        )
        .bind(&token_hash)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(None),
            Err(e) => {
                tracing::warn!("管理者セッション検証中に DB エラーが発生しました: {}", e);
                return Err(e);
            }
        };
        let admin_id: String = row.try_get("admin_id")?;
        if admin_id != self.config.admin_id {
            let _ = sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
                .bind(&token_hash)
                .execute(&self.pool)
                .await;
            return Ok(None);
        }
        let Some(expires_at) = row
            .try_get::<Option<i64>, _>("expires_at_unix")?
        else {
            let _ = sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
                .bind(&token_hash)
                .execute(&self.pool)
                .await;
            return Ok(None);
        };
        if expires_at <= Utc::now().timestamp() {
            let _ = sqlx::query("DELETE FROM admin_sessions WHERE token = ?")
                .bind(&token_hash)
                .execute(&self.pool)
                .await;
            return Ok(None);
        }
        self.cache_admin_session_if_epoch(
            token_hash,
            admin_id.clone(),
            expires_at,
            epoch_before,
        );
        Ok(Some(admin_id))
    }
}

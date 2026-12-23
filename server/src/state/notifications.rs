use super::*;

/// 領土侵略 DB 通知のクールダウン予約情報（保存失敗時に同一世代・同一予約のみ安全に復元する）
#[derive(Debug, Clone, Copy)]
pub struct CoreAttackDbNotifyReservation {
    pub key: (u16, u16),
    pub reserved_at: Instant,
    pub previous: Option<Instant>,
    pub season_id: i64,
    pub map_generation: u64,
}

/// 一括塗り集約における領土侵略の DB 履歴枠＋ライブ通知枠の対になった予約情報
#[derive(Debug, Clone, Copy)]
pub struct CoreAttackBatchNotifyReservation {
    pub key: (u16, u16),
    pub reserved_at: Instant,
    pub prev_live_cooldown: Option<Instant>,
    pub prev_db_cooldown: Option<Instant>,
    pub season_id: i64,
    pub map_generation: u64,
}

impl AppState {
    /// WS 配信直前から履歴保存終了まで送信側を保持する。中断・保存失敗でも破棄時に待機が解ける。
    #[must_use]
    pub(crate) fn begin_notification_save(&self) -> watch::Sender<()> {
        let (guard, done) = watch::channel(());
        let mut pending = self.pending_notification_saves.lock();
        pending.retain(|rx| rx.has_changed().is_ok());
        pending.push(done);
        guard
    }

    /// 現時点の保存だけを待つ。後発の通知は待機に追加せず、ロックも保持しない。
    pub(crate) async fn wait_for_announced_notifications(&self) {
        let earlier = self.pending_notification_saves.lock().clone();
        for mut done in earlier {
            let _ = done.changed().await;
        }
    }

    /// Web Push 配信ワーカー用のジョブ受信チャネルを 1 回だけ取り出す
    pub fn take_push_receiver(&self) -> Option<mpsc::Receiver<crate::push::PushDispatchJob>> {
        self.push_rx.lock().take()
    }

    /// 起動時に VAPID 鍵を環境変数または DB から初期化（未生成時は自動生成・永続化）する
    pub async fn init_vapid_keys(&self) -> Result<(), String> {
        let keys = crate::push::ensure_vapid_keys(&self.pool, &self.config).await?;
        *self.vapid_keys.write() = Some(keys);
        Ok(())
    }

    /// 現在の VAPID 公開鍵（Base64URL）を返す
    pub fn vapid_public_key_b64(&self) -> Option<String> {
        self.vapid_keys
            .read()
            .as_ref()
            .map(|k| k.public_key_b64.clone())
    }

    /// 指定ユーザー群へバックグラウンド Web Push 送信ジョブを非同期投入する（投入対象ユーザー数を返す）
    pub fn enqueue_push_to_users(
        &self,
        user_ids: &[i64],
        title: impl Into<String>,
        body: impl Into<String>,
        kind: impl Into<String>,
        tag: impl Into<String>,
    ) -> usize {
        if user_ids.is_empty()
            || self.push_disabled.load(Ordering::Acquire)
            || self.vapid_keys.read().is_none()
        {
            return 0;
        }
        let mut unique_ids = Vec::with_capacity(user_ids.len());
        let mut seen = HashSet::with_capacity(user_ids.len());
        for &uid in user_ids {
            if uid > 0 && seen.insert(uid) {
                unique_ids.push(uid);
            }
        }
        if unique_ids.is_empty() {
            return 0;
        }
        let target_count = unique_ids.len();
        let job = crate::push::PushDispatchJob {
            // action_mutex または世代確認済みの lifecycle 読み取りロックの保持中に記録する。
            generation: crate::push::PushGeneration {
                expected: self.map_generation.load(Ordering::Acquire),
                current: self.map_generation.clone(),
                lifecycle: self.season_lifecycle_lock.clone(),
            },
            user_ids: unique_ids,
            payload: crate::push::PushPayload {
                title: title.into(),
                body: body.into(),
                tag: tag.into(),
                kind: kind.into(),
                url: "/".to_string(),
            },
            ttl_secs: 3600,
            urgency: "high",
        };
        match self.push_tx.try_send(job) {
            Ok(()) => target_count,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.web_push_dropped_count.fetch_add(1, Ordering::Relaxed);
                tracing::warn!("Web Push 送信キューが満杯のためジョブをドロップしました");
                0
            }
            Err(mpsc::error::TrySendError::Closed(_)) => 0,
        }
    }

    /// 複数ユーザー向け同一内容の通知アイテム列を構築する（範囲ハイライト指定付き）
    #[allow(clippy::too_many_arguments)]
    pub fn build_bulk_user_notifications_with_cells(
        user_ids: &[i64],
        kind: &str,
        title: &str,
        message: &str,
        action_kind: Option<&str>,
        action_target_id: Option<i64>,
        read_user_id: Option<i64>,
        highlight_cells: Option<&str>,
    ) -> Vec<crate::db::NewUserNotification> {
        if user_ids.is_empty() {
            return Vec::new();
        }
        user_ids
            .iter()
            .copied()
            .filter(|&uid| uid > 0)
            .map(|uid| crate::db::NewUserNotification {
                user_id: uid,
                kind: kind.to_string(),
                title: title.to_string(),
                message: message.to_string(),
                action_kind: action_kind.map(str::to_string),
                action_target_id,
                highlight_cells: highlight_cells.map(str::to_string),
                is_read: read_user_id == Some(uid),
            })
            .collect()
    }

    /// 複数ユーザー向け同一内容の通知アイテム列を構築する（複数種別を一括永続化するバッチ組立用）
    pub fn build_bulk_user_notifications(
        user_ids: &[i64],
        kind: &str,
        title: &str,
        message: &str,
        action_kind: Option<&str>,
        action_target_id: Option<i64>,
        read_user_id: Option<i64>,
    ) -> Vec<crate::db::NewUserNotification> {
        Self::build_bulk_user_notifications_with_cells(
            user_ids,
            kind,
            title,
            message,
            action_kind,
            action_target_id,
            read_user_id,
            None,
        )
    }

    /// 領土侵略通知の本文を生成する（座標は範囲ハイライトデータ側へ持たせ本文を簡潔に保つ）
    pub fn format_core_attacked_message(attacker_name: &str, cell_count: usize) -> String {
        if cell_count > 1 {
            format!("「{}」に領土を {} マス奪われました！", attacker_name, cell_count)
        } else {
            format!("「{}」に領土を奪われました！", attacker_name)
        }
    }

    /// 領土侵略アラート（WS + WebPush + 永続化通知生成 + クールダウン予約）を共通処理する
    pub fn dispatch_core_attacked_alert(
        &self,
        recipients: &[i64],
        defender_faction_id: u16,
        attacker_faction_id: u16,
        attacker_name: &str,
        cells: &[[u16; 2]],
        total_captured_count: usize,
    ) -> (
        Vec<crate::db::NewUserNotification>,
        Option<CoreAttackDbNotifyReservation>,
    ) {
        if recipients.is_empty() || cells.is_empty() {
            return (Vec::new(), None);
        }
        let max_cells = crate::db::MAX_LOG_HIGHLIGHT_CELLS;
        let mut seen = HashSet::with_capacity(cells.len().min(max_cells));
        let mut deduped_cells = Vec::with_capacity(cells.len().min(max_cells));
        for &[x, y] in cells {
            if deduped_cells.len() >= max_cells {
                break;
            }
            if seen.insert((x, y)) {
                deduped_cells.push([x, y]);
            }
        }
        if deduped_cells.is_empty() {
            return (Vec::new(), None);
        }
        // 複数バッチやティック処理が同時に通過しないよう、配信前にクールダウンを原子的に判定・予約する
        let cooldown_key = (defender_faction_id, attacker_faction_id);
        let season_id = self.current_season_id();
        let map_generation = self.map_generation.load(Ordering::Acquire);
        let now = Instant::now();
        let prev_cooldown: Option<Instant>;
        {
            use dashmap::mapref::entry::Entry;
            match self.core_attack_alert_cooldown.entry(cooldown_key) {
                Entry::Occupied(mut occ) => {
                    if occ.get().elapsed()
                        < std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS)
                    {
                        return (Vec::new(), None);
                    }
                    prev_cooldown = Some(*occ.get());
                    occ.insert(now);
                }
                Entry::Vacant(vac) => {
                    prev_cooldown = None;
                    vac.insert(now);
                }
            }
        }
        let [cx, cy] = deduped_cells[0];
        let effective_count = total_captured_count.max(deduped_cells.len());
        let alert_msg = Self::format_core_attacked_message(attacker_name, effective_count);
        let core_event = serde_json::json!({
            "type": "core_attacked",
            "defender_faction_id": defender_faction_id,
            "attacker_faction_id": attacker_faction_id,
            "attacker_name": attacker_name,
            "cells": deduped_cells,
            "captured_count": effective_count,
        });
        let delivered = self.send_event_to_users(
            recipients,
            crate::protocol::encode_event_json(&core_event.to_string()),
        );
        let push_enqueued = self.enqueue_push_to_users(
            recipients,
            "侵略された！",
            alert_msg.clone(),
            "war",
            format!("core-{}-{}-{}", defender_faction_id, cx, cy),
        );
        // 実際に1接続以上へ配信またはPush投入できた場合のみクールダウン消費を確定する
        if delivered == 0 && push_enqueued == 0 {
            if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
                self.core_attack_alert_cooldown.entry(cooldown_key)
            {
                if *occ.get() == now {
                    if let Some(old) = prev_cooldown {
                        occ.insert(old);
                    } else {
                        occ.remove();
                    }
                }
            }
        }
        let prev_db_cooldown: Option<Instant>;
        let should_persist_db = {
            use dashmap::mapref::entry::Entry;
            match self.core_attack_db_notify_cooldown.entry(cooldown_key) {
                Entry::Occupied(mut occ) => {
                    if occ.get().elapsed()
                        < std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS)
                    {
                        prev_db_cooldown = None;
                        false
                    } else {
                        prev_db_cooldown = Some(*occ.get());
                        occ.insert(now);
                        true
                    }
                }
                Entry::Vacant(vac) => {
                    prev_db_cooldown = None;
                    vac.insert(now);
                    true
                }
            }
        };
        if !should_persist_db {
            return (Vec::new(), None);
        }
        let reservation = CoreAttackDbNotifyReservation {
            key: cooldown_key,
            reserved_at: now,
            previous: prev_db_cooldown,
            season_id,
            map_generation,
        };
        let hl_json = crate::db::serialize_highlight_cells(&deduped_cells);
        let items = Self::build_bulk_user_notifications_with_cells(
            recipients,
            "war",
            "侵略された！",
            &alert_msg,
            None,
            None,
            None,
            hl_json.as_deref(),
        );
        if items.is_empty() {
            self.rollback_core_attack_db_notify_cooldown(reservation);
            return (Vec::new(), None);
        }
        (items, Some(reservation))
    }

    /// 侵略通知の DB 保存失敗時に、同じ世代・同じ予約だけを対象にクールダウン予約を巻き戻す
    pub fn rollback_core_attack_db_notify_cooldown(&self, res: CoreAttackDbNotifyReservation) {
        if self.current_season_id() != res.season_id
            || self.map_generation.load(Ordering::Acquire) != res.map_generation
        {
            return;
        }
        if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
            self.core_attack_db_notify_cooldown.entry(res.key)
        {
            if *occ.get() == res.reserved_at {
                if let Some(old) = res.previous {
                    occ.insert(old);
                } else {
                    occ.remove();
                }
            }
        }
    }

    /// 呼び出し側が既に保持している `season_lifecycle_lock` 読み取りガード下で、
    /// 指定シーズン・マップ世代がアクティブな場合のみユーザー通知バッチを SQLite へ永続化する
    pub async fn persist_user_notifications_under_lifecycle_guard(
        &self,
        _lifecycle_guard: &tokio::sync::RwLockReadGuard<'_, ()>,
        season_id: i64,
        expected_map_gen: Option<u64>,
        items: &[crate::db::NewUserNotification],
    ) -> Result<usize, sqlx::Error> {
        if items.is_empty() {
            return Ok(0);
        }
        if self.current_season_id() != season_id
            || expected_map_gen.is_some_and(|g| self.map_generation.load(Ordering::Acquire) != g)
        {
            return Ok(0);
        }
        crate::db::insert_user_notifications(&self.pool, season_id, items).await
    }

    /// 指定シーズン・マップ世代が現在アクティブな場合のみユーザー通知バッチを SQLite へ永続化し、失敗時はエラーを返す
    pub async fn persist_user_notifications_for_season_with_gen_result(
        &self,
        season_id: i64,
        expected_map_gen: Option<u64>,
        items: &[crate::db::NewUserNotification],
    ) -> Result<usize, sqlx::Error> {
        if items.is_empty() {
            return Ok(0);
        }
        let lifecycle_guard = self.season_lifecycle_lock.read().await;
        self.persist_user_notifications_under_lifecycle_guard(
            &lifecycle_guard,
            season_id,
            expected_map_gen,
            items,
        )
        .await
    }

    /// 同一攻守ペアのライブ通知枠と DB 履歴枠を同一イベントへ同時に予約する（いずれかがクールダウン中なら None）
    pub fn reserve_core_attack_batch_notify(
        &self,
        defender_faction_id: u16,
        attacker_faction_id: u16,
    ) -> Option<CoreAttackBatchNotifyReservation> {
        self.reserve_core_attack_notify(defender_faction_id, attacker_faction_id, false)
            .map(|(reservation, _)| reservation)
    }

    // Tick ではオフライン中に履歴だけ残した後、復帰直後の別の攻撃をライブ配信できる。
    pub(super) fn reserve_core_attack_notify(
        &self,
        defender_faction_id: u16,
        attacker_faction_id: u16,
        allow_live_only: bool,
    ) -> Option<(CoreAttackBatchNotifyReservation, bool)> {
        let cooldown_key = (defender_faction_id, attacker_faction_id);
        let now = Instant::now();
        let season_id = self.current_season_id();
        let map_generation = self.map_generation.load(Ordering::Acquire);
        let prev_live_cooldown: Option<Instant>;
        {
            use dashmap::mapref::entry::Entry;
            match self.core_attack_alert_cooldown.entry(cooldown_key) {
                Entry::Occupied(mut occ) => {
                    if occ.get().elapsed()
                        < std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS)
                    {
                        return None;
                    }
                    prev_live_cooldown = Some(*occ.get());
                    occ.insert(now);
                }
                Entry::Vacant(vac) => {
                    prev_live_cooldown = None;
                    vac.insert(now);
                }
            }
        }
        let prev_db_cooldown: Option<Instant>;
        let db_reserved = {
            use dashmap::mapref::entry::Entry;
            match self.core_attack_db_notify_cooldown.entry(cooldown_key) {
                Entry::Occupied(mut occ) => {
                    if occ.get().elapsed()
                        < std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS)
                    {
                        prev_db_cooldown = None;
                        false
                    } else {
                        prev_db_cooldown = Some(*occ.get());
                        occ.insert(now);
                        true
                    }
                }
                Entry::Vacant(vac) => {
                    prev_db_cooldown = None;
                    vac.insert(now);
                    true
                }
            }
        };
        if !db_reserved && !allow_live_only {
            // DB 枠が既にクールダウン中なら、直前に確保した自分のライブ通知枠だけを解放する
            if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
                self.core_attack_alert_cooldown.entry(cooldown_key)
            {
                if *occ.get() == now {
                    if let Some(old) = prev_live_cooldown {
                        occ.insert(old);
                    } else {
                        occ.remove();
                    }
                }
            }
            return None;
        }
        Some((CoreAttackBatchNotifyReservation {
            key: cooldown_key,
            reserved_at: now,
            prev_live_cooldown,
            prev_db_cooldown,
            season_id,
            map_generation,
        }, db_reserved))
    }

    /// 一括塗り侵略通知の予約のうち、自分の DB 履歴枠だけを解放する（ライブ通知は継続するケース用）
    pub fn rollback_core_attack_batch_db_only(&self, res: &CoreAttackBatchNotifyReservation) {
        if self.current_season_id() != res.season_id
            || self.map_generation.load(Ordering::Acquire) != res.map_generation
        {
            return;
        }
        if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
            self.core_attack_db_notify_cooldown.entry(res.key)
        {
            if *occ.get() == res.reserved_at {
                if let Some(old) = res.prev_db_cooldown {
                    occ.insert(old);
                } else {
                    occ.remove();
                }
            }
        }
    }

    /// 一括塗り侵略通知の予約について、自分の DB 履歴枠とライブ通知枠の両方を解放する
    pub fn rollback_core_attack_batch_notify_all(&self, res: CoreAttackBatchNotifyReservation) {
        self.rollback_core_attack_batch_db_only(&res);
        if self.current_season_id() != res.season_id
            || self.map_generation.load(Ordering::Acquire) != res.map_generation
        {
            return;
        }
        if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
            self.core_attack_alert_cooldown.entry(res.key)
        {
            if *occ.get() == res.reserved_at {
                if let Some(old) = res.prev_live_cooldown {
                    occ.insert(old);
                } else {
                    occ.remove();
                }
            }
        }
    }

    /// 予約済みのライブ通知枠を使って WS / WebPush の侵略ライブ通知を配信する（未配信時は自分の予約だけ解放）
    pub fn dispatch_core_attacked_live_alert_with_reservation(
        &self,
        groups: &[(Vec<i64>, Vec<[u16; 2]>, usize)],
        res: CoreAttackBatchNotifyReservation,
        attacker_name: &str,
    ) {
        let (defender_faction_id, attacker_faction_id) = res.key;
        let max_cells = crate::db::MAX_LOG_HIGHLIGHT_CELLS;
        let mut prepared: Vec<(&[i64], Vec<[u16; 2]>, usize)> = Vec::with_capacity(groups.len());
        for (recipients, cells, total_captured_count) in groups {
            if recipients.is_empty() || cells.is_empty() {
                continue;
            }
            let mut seen = HashSet::with_capacity(cells.len().min(max_cells));
            let mut deduped = Vec::with_capacity(cells.len().min(max_cells));
            for &[x, y] in cells {
                if deduped.len() >= max_cells {
                    break;
                }
                if seen.insert((x, y)) {
                    deduped.push([x, y]);
                }
            }
            if !deduped.is_empty() {
                let effective = (*total_captured_count).max(deduped.len());
                prepared.push((recipients.as_slice(), deduped, effective));
            }
        }
        let mut total_delivered = 0usize;
        let mut total_push = 0usize;
        for (recipients, deduped_cells, effective_count) in &prepared {
            let [cx, cy] = deduped_cells[0];
            let alert_msg = Self::format_core_attacked_message(attacker_name, *effective_count);
            let core_event = serde_json::json!({
                "type": "core_attacked",
                "defender_faction_id": defender_faction_id,
                "attacker_faction_id": attacker_faction_id,
                "attacker_name": attacker_name,
                "cells": deduped_cells,
                "captured_count": effective_count,
            });
            total_delivered += self.send_event_to_users(
                recipients,
                crate::protocol::encode_event_json(&core_event.to_string()),
            );
            total_push += self.enqueue_push_to_users(
                recipients,
                "侵略された！",
                alert_msg,
                "war",
                format!("core-{}-{}-{}", defender_faction_id, cx, cy),
            );
        }
        if total_delivered == 0 && total_push == 0 {
            if self.current_season_id() == res.season_id
                && self.map_generation.load(Ordering::Acquire) == res.map_generation
            {
                if let dashmap::mapref::entry::Entry::Occupied(mut occ) =
                    self.core_attack_alert_cooldown.entry(res.key)
                {
                    if *occ.get() == res.reserved_at {
                        if let Some(old) = res.prev_live_cooldown {
                            occ.insert(old);
                        } else {
                            occ.remove();
                        }
                    }
                }
            }
        }
    }

    /// 指定シーズン・マップ世代が現在アクティブな場合のみユーザー通知バッチを SQLite へ永続化する
    pub async fn persist_user_notifications_for_season_with_gen(
        &self,
        season_id: i64,
        expected_map_gen: Option<u64>,
        items: &[crate::db::NewUserNotification],
    ) -> usize {
        match self
            .persist_user_notifications_for_season_with_gen_result(
                season_id,
                expected_map_gen,
                items,
            )
            .await
        {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("ユーザー通知の永続化に失敗しました: {}", e);
                0
            }
        }
    }

    /// 指定シーズンが現在アクティブな場合のみユーザー通知バッチを SQLite へ永続化する（テスト用）
    #[cfg(test)]
    pub async fn persist_user_notifications_for_season(
        &self,
        season_id: i64,
        items: &[crate::db::NewUserNotification],
    ) -> usize {
        self.persist_user_notifications_for_season_with_gen(season_id, None, items)
            .await
    }

    /// 指定シーズン・マップ世代が現在アクティブな場合のみ複数ユーザーへ同一内容の通知を一括永続化する
    #[allow(clippy::too_many_arguments)]
    pub async fn persist_user_notifications_bulk_for_season_with_gen(
        &self,
        season_id: i64,
        expected_map_gen: Option<u64>,
        user_ids: &[i64],
        kind: &str,
        title: &str,
        message: &str,
        action_kind: Option<&str>,
        action_target_id: Option<i64>,
        read_user_id: Option<i64>,
    ) -> usize {
        let items = Self::build_bulk_user_notifications(
            user_ids,
            kind,
            title,
            message,
            action_kind,
            action_target_id,
            read_user_id,
        );
        self.persist_user_notifications_for_season_with_gen(season_id, expected_map_gen, &items)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Board;
    use crate::config::Config;
    use crate::db::init_memory_db;
    use crate::map_gen::MapGenParams;

    fn test_state(pool: sqlx::SqlitePool) -> AppState {
        let cfg = Config {
            bind_addr: "127.0.0.1:0".into(),
            db_path: std::path::PathBuf::from(":memory:"),
            static_dir: std::path::PathBuf::from("."),
            dev_mode: false,
            map_seed: Some(1),
            admin_id: "admin".into(),
            admin_password: None,
            trust_proxy: false,
            trusted_proxies: crate::config::default_loopback_proxies(),
            proxy_ip_header: crate::config::ProxyIpHeader::Auto,
            proxy_trusted_hops: 1,
            cookie_secure: false,
            allowed_origins: Vec::new(),
            db_synchronous_full: false,
            backup_dir: std::path::PathBuf::from("data/backups"),
            backup_instance_id: None,
            backup_interval_hours: 0,
            backup_keep_count: 7,
            max_users_per_season: 2000,
            register_daily_limit_per_ip: 10,
            invite_code: None,
            turnstile_site_key: None,
            turnstile_secret_key: None,
            metrics_token: None,
            vapid_public_key: None,
            vapid_private_key: None,
            vapid_subject: None,
            push_allowed_hosts: Vec::new(),
            rayon_threads: None,
        };
        let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1)
    }

    #[tokio::test]
    async fn failed_invasion_notification_persist_rolls_back_only_same_gen_and_reservation() {
        let pool = init_memory_db().await.unwrap();
        let state = test_state(pool);
        let now = crate::db::now_rfc3339();
        sqlx::query("INSERT INTO users (id, username, password_hash, created_at) VALUES (999, 'def', 'h', ?)")
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        // 一時的なDB書き込み失敗を模擬するトリガーを仕込む
        sqlx::query(
            "CREATE TRIGGER fail_notif BEFORE INSERT ON user_notifications
             BEGIN SELECT RAISE(ABORT, 'simulated db error'); END",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        // 1) DB保存失敗時に予約をロールバックする
        let (items1, res1) = state.dispatch_core_attacked_alert(
            &[999],
            2,
            1,
            "Attacker",
            &[[10, 10]],
            1,
        );
        assert_eq!(items1.len(), 1);
        let res1 = res1.expect("DB通知クールダウン予約が返るべきです");
        assert!(state.core_attack_db_notify_cooldown.contains_key(&(2, 1)));

        let err = state
            .persist_user_notifications_for_season_with_gen_result(
                1,
                Some(res1.map_generation),
                &items1,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("simulated db error"), "{err}");
        state.rollback_core_attack_db_notify_cooldown(res1);
        assert!(
            !state.core_attack_db_notify_cooldown.contains_key(&(2, 1)),
            "保存失敗のロールバック後は次の侵略通知が抑止されないこと"
        );

        // 2) 障害復旧後に再実行すると DB 通知が生成・保存され、クールダウンが確定する
        sqlx::query("DROP TRIGGER fail_notif")
            .execute(&state.pool)
            .await
            .unwrap();
        let (items2, res2) = state.dispatch_core_attacked_alert(
            &[999],
            2,
            1,
            "Attacker",
            &[[10, 10]],
            1,
        );
        assert_eq!(items2.len(), 1);
        let res2 = res2.expect("2回目の予約が成立すること");
        let saved = state
            .persist_user_notifications_for_season_with_gen_result(
                1,
                Some(res2.map_generation),
                &items2,
            )
            .await
            .unwrap();
        assert_eq!(saved, 1);

        // 3) 古い予約 (res1) でロールバックしても、新しい予約 (res2) は消されないこと
        state.rollback_core_attack_db_notify_cooldown(res1);
        assert_eq!(
            state.core_attack_db_notify_cooldown.get(&(2, 1)).map(|v| *v),
            Some(res2.reserved_at)
        );

        // 4) マップ世代が変わった後に旧予約 (res2) でロールバックしても新世代のエントリは消されないこと
        state.map_generation.fetch_add(1, Ordering::AcqRel);
        state.rollback_core_attack_db_notify_cooldown(res2);
        assert_eq!(
            state.core_attack_db_notify_cooldown.get(&(2, 1)).map(|v| *v),
            Some(res2.reserved_at)
        );
    }

    #[tokio::test]
    async fn enqueue_push_is_suppressed_when_push_disabled() {
        let pool = init_memory_db().await.unwrap();
        let state = test_state(pool);
        state.init_vapid_keys().await.unwrap();
        let mut rx = state.take_push_receiver().unwrap();

        state.push_disabled.store(true, Ordering::Release);
        let enqueued = state.enqueue_push_to_users(&[1], "title", "body", "war", "tag");
        assert_eq!(enqueued, 0, "push_disabled=true のときは Web Push を投入しないこと");
        assert!(rx.try_recv().is_err());

        state.push_disabled.store(false, Ordering::Release);
        let enqueued2 = state.enqueue_push_to_users(&[1], "title", "body", "war", "tag");
        assert_eq!(enqueued2, 1);
        assert!(rx.try_recv().is_ok());
    }
}

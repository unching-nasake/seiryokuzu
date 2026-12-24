mod broadcast;
mod commit;
mod conditional_ceasefire;
mod notify;
mod pipeline;
mod timelapse;
mod tx;

pub(crate) use timelapse::{
    compress_initial_timelapse_frame, insert_initial_timelapse_frame_in_tx,
    is_strong_timelapse_content_hash, TimelapseAllianceSnapshot,
};
#[cfg(test)]
pub(crate) use timelapse::compute_timelapse_content_hash;
#[cfg(test)]
pub(super) use timelapse::prune_excess_timelapse_frames_in_tx;

use super::*;

pub(super) const MANUAL_TICK_IDEMPOTENCY_SETTING_KEY: &str = "manual_tick_idempotency";
pub(super) const MANUAL_TICK_IDEMPOTENCY_MAX_ENTRIES: usize = 32;
pub(crate) const ADMIN_WRITE_AUTH_UNAUTHORIZED_SENTINEL: &str = "__ADMIN_WRITE_AUTH_UNAUTHORIZED__";
pub(crate) const ADMIN_WRITE_AUTH_UNAVAILABLE_SENTINEL: &str = "__ADMIN_WRITE_AUTH_UNAVAILABLE__";
pub(crate) const MANUAL_TICK_PENDING: &str = "未処理の定期ティックがあります。定期更新後に再試行してください";
pub(crate) const MANUAL_TICK_CHANGED: &str = "Tick番号または上限が変わりました。最新の状態を確認してから実行してください";
pub(crate) const MANUAL_TICK_NOT_FOUND: &str = "実行済みのTickを確認できませんでした。新しいTickは実行していません";
pub(crate) const MANUAL_TICK_BOARD_MISMATCH_SENTINEL: &str = "__MANUAL_TICK_BOARD_MISMATCH__";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManualTickBoardGuard {
    pub(crate) expected_season_id: i64,
    pub(crate) entity_generation: String,
    pub(crate) expected_tick_number: Option<u32>,
    pub(crate) expected_max_ticks: Option<u32>,
    pub(crate) lookup_only: bool,
}

#[derive(serde::Serialize)]
pub(crate) struct ManualTickResult {
    #[serde(flatten)]
    pub(crate) summary: TickSummary,
    pub(crate) replayed: bool,
}

pub(crate) fn is_manual_tick_board_mismatch_err(msg: &str) -> bool {
    msg == MANUAL_TICK_BOARD_MISMATCH_SENTINEL
}

pub(crate) fn admin_auth_err_to_string(err: crate::api::admin::AdminWriteAuthError) -> String {
    match err {
        crate::api::admin::AdminWriteAuthError::Unauthorized => {
            ADMIN_WRITE_AUTH_UNAUTHORIZED_SENTINEL.to_string()
        }
        crate::api::admin::AdminWriteAuthError::Unavailable => {
            ADMIN_WRITE_AUTH_UNAVAILABLE_SENTINEL.to_string()
        }
    }
}

pub(crate) fn parse_admin_auth_err(msg: &str) -> Option<crate::api::admin::AdminWriteAuthError> {
    match msg {
        ADMIN_WRITE_AUTH_UNAUTHORIZED_SENTINEL => {
            Some(crate::api::admin::AdminWriteAuthError::Unauthorized)
        }
        ADMIN_WRITE_AUTH_UNAVAILABLE_SENTINEL => {
            Some(crate::api::admin::AdminWriteAuthError::Unavailable)
        }
        _ => None,
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub(super) struct ManualTickIdempotencyEntry {
    pub(super) season_id: i64,
    #[serde(default)]
    pub(super) entity_generation: Option<String>,
    pub(super) op_id: String,
    pub(super) summary: TickSummary,
}

pub(crate) const MANUAL_TICK_HISTORY_UNAVAILABLE: &str =
    "手動ティックの操作履歴を確認できないため処理を中止しました";

/// 初回のキー未作成だけを空履歴とし、一部でも破損していれば上書きを防ぐ。
fn parse_manual_tick_history(raw: Option<&str>) -> Result<Vec<ManualTickIdempotencyEntry>, String> {
    match raw {
        None => Ok(Vec::new()),
        Some(raw) => serde_json::from_str(raw).map_err(|_| MANUAL_TICK_HISTORY_UNAVAILABLE.into()),
    }
}

impl AppState {
    /// 管理者/開発者による手動ティック実行（開催フェーズ以外では拒否）
    #[cfg(test)]
    pub async fn execute_manual_tick(&self) -> Result<TickSummary, String> {
        self.execute_manual_tick_with_clock_and_op_id(Utc::now, None)
            .await
    }

    /// 管理者セッション再認可・盤面世代照合付きの手動ティック実行（排他取得後と更新TX内でセッション有効性を再確認）
    pub(crate) async fn execute_manual_tick_with_guard_and_session(
        &self,
        op_id: Option<String>,
        board_guard: Option<&ManualTickBoardGuard>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
    ) -> Result<ManualTickResult, String> {
        self.execute_manual_tick_with_clock_and_guard_and_session(
            Utc::now,
            op_id,
            board_guard,
            admin_session,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn execute_manual_tick_with_clock(
        &self,
        clock: impl FnOnce() -> chrono::DateTime<Utc>,
    ) -> Result<TickSummary, String> {
        self.execute_manual_tick_with_clock_and_guard_and_session(clock, None, None, None)
            .await
            .map(|result| result.summary)
    }

    #[cfg(test)]
    pub(crate) async fn execute_manual_tick_with_clock_and_op_id(
        &self,
        clock: impl FnOnce() -> chrono::DateTime<Utc>,
        op_id: Option<String>,
    ) -> Result<TickSummary, String> {
        self.execute_manual_tick_with_clock_and_guard_and_session(clock, op_id, None, None)
            .await
            .map(|result| result.summary)
    }

    pub(crate) async fn execute_manual_tick_with_clock_and_guard_and_session(
        &self,
        clock: impl FnOnce() -> chrono::DateTime<Utc>,
        op_id: Option<String>,
        board_guard: Option<&ManualTickBoardGuard>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
    ) -> Result<ManualTickResult, String> {
        #[cfg(test)]
        self.record_admin_lock_wait();
        let action_guard = self.action_mutex.lock().await;
        if let Some(session) = admin_session {
            crate::api::admin::verify_admin_write_session_status(self, session)
                .await
                .map_err(admin_auth_err_to_string)?;
        }
        let season_id = self.current_season_id();
        let current_entity_gen = self
            .current_entity_generation()
            .await
            .map_err(|e| format!("エンティティ世代の読み込み失敗: {}", e))?;
        if let Some(guard) = board_guard {
            if guard.expected_season_id != season_id
                || guard.entity_generation != current_entity_gen
            {
                return Err(MANUAL_TICK_BOARD_MISMATCH_SENTINEL.to_string());
            }
        }
        if op_id.is_some() || board_guard.is_some_and(|guard| guard.lookup_only) {
            let raw = load_setting_strict(&self.pool, MANUAL_TICK_IDEMPOTENCY_SETTING_KEY)
                .await
                .map_err(|e| format!("手動ティック操作IDの読み込み失敗: {}", e))?;
            let entries = parse_manual_tick_history(raw.as_deref())?;
            if let Some(existing) = entries.into_iter().find(|entry| {
                entry.season_id == season_id
                    && entry.entity_generation.as_deref() == Some(current_entity_gen.as_str())
                    && Some(&entry.op_id) == op_id.as_ref()
            }) {
                return Ok(ManualTickResult { summary: existing.summary, replayed: true });
            }
        }
        let now = clock();
        // 確定結果の再照合は許可し、確認から状態が進んだ場合の新規実行だけ止める。
        if let Some(guard) = board_guard {
            if guard.lookup_only {
                return Err(MANUAL_TICK_NOT_FOUND.into());
            }
            if guard.expected_tick_number.is_some_and(|v| v != self.tick_number_at(now))
                || guard.expected_max_ticks.is_some_and(|v| v != self.current_game_rules().max_ticks)
            {
                return Err(MANUAL_TICK_CHANGED.into());
            }
        }
        match self.phase_at(now) {
            SeasonPhase::Active => {}
            SeasonPhase::Preparation => {
                return Err("準備フェーズ中はティックを実行できません".into());
            }
            SeasonPhase::Frozen => {
                return Err("凍結フェーズ中はティックを実行できません".into());
            }
        }
        // 操作IDの再送は上で解決し、新規の手動加算だけを定期枠の確定まで待たせる。
        let rules = self.current_game_rules();
        let phase_override = self.current_phase_override();
        let offset = *self.manual_tick_offset.read();
        let cycle_id = self.current_cycle_id();
        if self
            .has_pending_catchup_active_tick_at(now, rules, phase_override, offset, cycle_id)
            .await?
        {
            return Err(MANUAL_TICK_PENDING.into());
        }
        // 最終枠の補完猶予切れから監視側の凍結確定まで、盤面を余分に進めない。
        if self.actual_tick_number_with_for_cycle_at(now, rules, phase_override, offset, cycle_id)
            >= rules.max_ticks
        {
            return Err("最大 Tick に到達し、凍結フェーズへ移行中です".into());
        }
        self.execute_tick_locked_with_session(
            action_guard,
            true,
            false,
            None,
            None,
            Some(now),
            None,
            op_id,
            admin_session,
        )
        .await
        .map(|summary| ManualTickResult { summary, replayed: false })
    }

    /// 毎時00分または手動操作によるターンティック処理を実行する
    #[cfg(test)]
    pub async fn execute_hourly_tick(&self, is_manual: bool) -> Result<TickSummary, String> {
        let action_guard = self.action_mutex.lock().await;
        self.execute_tick_locked(
            action_guard,
            is_manual,
            false,
            None,
            None,
            None,
            None,
            None,
        )
        .await
    }

    /// 定期スケジューラからのターンティック処理を実行する（action_mutex 内でフェーズ・境界条件・対象分・既実行キーを再検証し、完了キーを同一TXで原子保存）
    #[cfg(test)]
    pub async fn execute_scheduled_tick(
        &self,
        allow_when_frozen_boundary: bool,
        minute_key: i64,
        hour_key: Option<(i64, u32)>,
        now: chrono::DateTime<Utc>,
    ) -> Result<Option<TickSummary>, String> {
        self.execute_scheduled_tick_for_slot(
            allow_when_frozen_boundary,
            minute_key,
            hour_key,
            now,
            now,
        )
        .await
    }

    /// 自動日程でカスタム上限 `rules.max_ticks` にちょうど到達する最終定期枠の時刻を返す。
    /// 手動オフセットのみで既に上限到達済み、または自然開催帯内に収まらない場合は `None`。
    pub(crate) fn custom_limit_final_slot_utc(
        &self,
        rules: crate::board::GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
    ) -> Option<chrono::DateTime<Utc>> {
        if phase_override.is_some() || offset >= rules.max_ticks {
            return None;
        }
        let schedule = SeasonSchedule::from_rules(rules);
        let deducted = self.ticks_before_regeneration(cycle_id, schedule);
        let needed_calendar_ticks = i64::from(rules.max_ticks - offset) + i64::from(deducted);
        let tick_interval = i64::from(rules.tick_interval_minutes.max(1));
        let total_minutes = needed_calendar_ticks.checked_mul(tick_interval)?;
        let slot_dt = cycle_start_utc(cycle_id, schedule) + chrono::Duration::minutes(total_minutes);
        if is_cycle_start_minute(slot_dt, cycle_id, schedule)
            || compute_phase_jst_for_cycle(slot_dt, cycle_id, schedule) != SeasonPhase::Active
        {
            return None;
        }
        Some(slot_dt)
    }

    /// 自動日程において、自然終了より前に到達する上限（設定上限・手動Tick加算・盤面再生成控除を反映）が存在するかを返す。
    /// 実際の上限到達枠が自然終了以降であれば false を返し、自然終了枠の実行を維持する。
    pub(crate) fn has_earlier_custom_limit_before_natural_end(
        &self,
        rules: crate::board::GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
    ) -> bool {
        if phase_override.is_some() {
            return false;
        }
        offset >= rules.max_ticks
            || self
                .custom_limit_final_slot_utc(rules, phase_override, offset, cycle_id)
                .is_some()
    }

    /// Active フェーズで現在時刻 `now` に対して定期実行可能なスロットを解決する。
    /// 自動日程でカスタム上限 `rules.max_ticks` に到達済みの場合は、後続枠へ進まず上限到達時の最終枠のみを
    /// 補完猶予 (`SCHEDULE_CATCHUP_GRACE_MINUTES`) 内で返す。
    pub(crate) fn resolve_catchup_active_slot_at(
        &self,
        now: chrono::DateTime<Utc>,
        rules: crate::board::GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
    ) -> Option<chrono::DateTime<Utc>> {
        let schedule = SeasonSchedule::from_rules(rules);
        if phase_override.is_none() {
            if compute_phase_jst_for_cycle(now, cycle_id, schedule) != SeasonPhase::Active {
                return None;
            }
            let tick_num = self.actual_tick_number_with_for_cycle_at(
                now,
                rules,
                phase_override,
                offset,
                cycle_id,
            );
            if tick_num >= rules.max_ticks {
                let final_slot_dt =
                    self.custom_limit_final_slot_utc(rules, phase_override, offset, cycle_id)?;
                let lag_min = (now.timestamp() / 60) - (final_slot_dt.timestamp() / 60);
                return (0..=SCHEDULE_CATCHUP_GRACE_MINUTES)
                    .contains(&lag_min)
                    .then_some(final_slot_dt);
            }
        } else if phase_override != Some(SeasonPhase::Active) || offset >= rules.max_ticks {
            return None;
        }
        let tick_interval = rules.tick_interval_minutes.max(1);
        let slot_dt = crate::season::latest_scheduled_slot_within_anchor(
            now,
            tick_interval,
            cycle_start_utc(cycle_id, schedule),
            SCHEDULE_CATCHUP_GRACE_MINUTES,
        )?;
        if phase_override.is_none()
            && (is_cycle_start_minute(slot_dt, cycle_id, schedule)
                || compute_phase_jst_for_cycle(slot_dt, cycle_id, schedule) != SeasonPhase::Active)
        {
            return None;
        }
        Some(slot_dt)
    }

    /// 現在時刻 `now` 時点で未処理の定期Tick（カスタム上限の最終枠など）が補完猶予内で実行可能かを判定する。
    /// `action_mutex` 保持下でのみ呼び出すこと。
    pub(crate) async fn has_pending_catchup_active_tick_at(
        &self,
        now: chrono::DateTime<Utc>,
        rules: crate::board::GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
    ) -> Result<bool, String> {
        self.pending_catchup_active_slot_at(
            now,
            rules,
            phase_override,
            offset,
            cycle_id,
            None,
        )
        .await
        .map(|slot| slot.is_some())
    }

    /// 補完禁止境界と実行済みキーを除外した実行待ちの枠。action_mutex 保持下で使う。
    pub(crate) async fn pending_catchup_active_slot_at(
        &self,
        now: chrono::DateTime<Utc>,
        rules: crate::board::GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
        extra_min_catchup: Option<i64>,
    ) -> Result<Option<chrono::DateTime<Utc>>, String> {
        let Some(slot_dt) =
            self.resolve_catchup_active_slot_at(now, rules, phase_override, offset, cycle_id)
        else {
            return Ok(None);
        };
        let slot_mk = slot_dt.timestamp() / 60;
        if extra_min_catchup.is_some_and(|min_mk| slot_mk < min_mk) {
            return Ok(None);
        }
        if self
            .map_regenerated_at
            .read()
            .is_some_and(|reset| slot_mk <= reset.timestamp() / 60)
        {
            return Ok(None);
        }
        if self
            .tick_catchup_min_minute
            .read()
            .is_some_and(|min_mk| slot_mk < min_mk)
        {
            return Ok(None);
        }
        if rules.tick_interval_minutes.max(1) == 60 {
            let bucket = slot_dt.timestamp() / 3600;
            let expected = format!("{}:{}", bucket, slot_dt.hour());
            if load_setting_strict(&self.pool, "last_tick_hour")
                .await
                .map_err(|e| format!("last_tick_hour 読み込み失敗: {}", e))?
                .is_some_and(|v| {
                    crate::runtime::tasks::parse_hour_key(&v)
                        .is_some_and(|(saved_bucket, _)| saved_bucket >= bucket)
                        || v.trim() == expected
                })
            {
                return Ok(None);
            }
        }
        if load_setting_strict(&self.pool, "last_tick_minute")
            .await
            .map_err(|e| format!("last_tick_minute 読み込み失敗: {}", e))?
            .and_then(|s| s.trim().parse::<i64>().ok())
            .is_some_and(|saved| saved >= slot_mk)
        {
            return Ok(None);
        }
        Ok(Some(slot_dt))
    }

    /// 定期監視用: カスタム上限に到達済みかつ未凍結で、最終枠の補完猶予が切れて定期Tickを実行できない場合に、
    /// 盤面処理を走らせず自動凍結だけを確定する。補完可能な枠が残っている場合は false を返して定期Tickへ委ねる。
    /// 排他取得後に `clock()` を呼び出して最終枠の猶予とフェーズを再判定する。
    pub(crate) async fn finalize_expired_custom_limit_auto_freeze_with_clock(
        &self,
        extra_min_catchup: Option<i64>,
        clock: impl Fn() -> chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        // 通常時はロック・DBアクセスなしで即座に抜ける
        let pre_now = clock();
        let pre_season_id = self.current_season_id();
        if self.auto_frozen_season_id.load(Ordering::Acquire) == pre_season_id {
            return Ok(false);
        }
        let pre_rules = self.current_game_rules();
        if self.phase_at(pre_now) != SeasonPhase::Active
            || self.actual_tick_number_at(pre_now) < pre_rules.max_ticks
        {
            return Ok(false);
        }

        let _action_guard = self.action_mutex.lock().await;
        // 排他取得後の現在時刻で最終枠の猶予とフェーズを再判定する
        let now = clock();
        let season_id = self.current_season_id();
        if self.auto_frozen_season_id.load(Ordering::Acquire) == season_id {
            return Ok(false);
        }
        let rules = self.current_game_rules();
        let phase_override = *self.phase_override.read();
        let offset = *self.manual_tick_offset.read();
        let cycle_id = self.current_cycle_id();
        let schedule = SeasonSchedule::from_rules(rules);
        let natural_phase = compute_phase_jst_for_cycle(now, cycle_id, schedule);
        let can_auto_freeze = match phase_override {
            None => natural_phase == SeasonPhase::Active,
            Some(SeasonPhase::Active) => true,
            Some(_) => false,
        };
        if !can_auto_freeze
            || self.actual_tick_number_with_for_cycle_at(
                now,
                rules,
                phase_override,
                offset,
                cycle_id,
            ) < rules.max_ticks
        {
            return Ok(false);
        }
        // 補完猶予内で定期Tickがまだ実行できるなら盤面処理を伴う定期Tickへ委ねる
        if self
            .pending_catchup_active_slot_at(
                now,
                rules,
                phase_override,
                offset,
                cycle_id,
                extra_min_catchup,
            )
            .await?
            .is_some()
        {
            return Ok(false);
        }

        let ap_cfg = self.current_ap_config();
        let was_boost = self.endgame_boost_active.load(Ordering::Acquire);
        let effective_max_ap = ap_cfg.effective_bounds(false).0;
        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("補完猶予超過自動凍結TX開始失敗: {}", e))?;
        save_setting_in_tx(&mut tx, "auto_frozen_season_id", &season_id.to_string())
            .await
            .map_err(|e| format!("自動凍結フラグ保存失敗: {}", e))?;
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(
                season_id,
                0,
                "システム",
                0,
                "system",
                "最大T到達により凍結フェーズへ移行",
            ),
        )
        .await
        .map_err(|e| format!("行動ログ記録失敗: {}", e))?;
        if was_boost {
            save_setting_in_tx(&mut tx, "endgame_boost_active", "0")
                .await
                .map_err(|e| format!("終盤ブースト状態保存失敗: {}", e))?;
        }
        save_setting_in_tx(
            &mut tx,
            "last_synced_phase",
            &format_synced_phase_setting(season_id, SeasonPhase::Frozen),
        )
        .await
        .map_err(|e| format!("同期済みフェーズ保存失敗: {}", e))?;
        tx.commit()
            .await
            .map_err(|e| format!("補完猶予超過自動凍結コミット失敗: {}", e))?;

        self.auto_frozen_season_id
            .store(season_id, Ordering::Release);
        self.endgame_boost_active.store(false, Ordering::Release);
        self.record_committed_phase(season_id, SeasonPhase::Frozen, false);
        self.broadcast_phase_sync(
            SeasonPhase::Frozen,
            self.tick_number_at(now),
            AP_UNCHANGED,
            self.next_refill_unix_at(now),
            season_id,
        );
        if was_boost {
            let boost_event = serde_json::json!({
                "type": "endgame_boost_updated",
                "effective_max_ap": effective_max_ap,
                "endgame_boost": false,
            });
            self.broadcast_event_frame(encode_event_json(&boost_event.to_string()));
        }
        Ok(true)
    }

    /// 遅延補完・分跨ぎ終了境界対応の定期スケジューラ用ターンティック処理を実行する（テスト互換用）
    #[cfg(test)]
    pub async fn execute_scheduled_tick_for_slot(
        &self,
        allow_when_frozen_boundary: bool,
        slot_minute_key: i64,
        slot_hour_key: Option<(i64, u32)>,
        slot_now: chrono::DateTime<Utc>,
        current_now: chrono::DateTime<Utc>,
    ) -> Result<Option<TickSummary>, String> {
        self.execute_scheduled_tick_for_slot_with_clock(
            allow_when_frozen_boundary,
            slot_minute_key,
            slot_hour_key,
            slot_now,
            move || current_now,
        )
        .await
    }

    /// 遅延補完・分跨ぎ終了境界対応の定期スケジューラ用ターンティック処理を実行する。
    /// 排他取得後に `clock()` を呼び出して最終枠の猶予とフェーズを再判定する。
    pub async fn execute_scheduled_tick_for_slot_with_clock(
        &self,
        allow_when_frozen_boundary: bool,
        slot_minute_key: i64,
        _slot_hour_key: Option<(i64, u32)>,
        slot_now: chrono::DateTime<Utc>,
        clock: impl FnOnce() -> chrono::DateTime<Utc>,
    ) -> Result<Option<TickSummary>, String> {
        let action_guard = self.action_mutex.lock().await;
        // 排他取得後の現在時刻で実行対象の定期枠・猶予・フェーズを再解決する
        let current_now = clock();
        let season_id = self.current_season_id();
        let cycle_id = self.current_cycle_id();
        let rules = self.current_game_rules();
        let schedule = SeasonSchedule::from_rules(rules);
        let phase_override = *self.phase_override.read();
        let offset = *self.manual_tick_offset.read();
        let current_phase = self.phase_at(current_now);
        let (effective_slot_now, effective_slot_minute_key) = if allow_when_frozen_boundary {
            let is_valid_boundary = phase_override.is_none()
                && self.auto_frozen_season_id.load(Ordering::Acquire) != season_id
                && current_phase == SeasonPhase::Frozen
                && !self.has_earlier_custom_limit_before_natural_end(
                    rules,
                    phase_override,
                    offset,
                    cycle_id,
                )
                && is_season_end_boundary_minute_for_cycle(slot_now, cycle_id, schedule)
                && current_season_end_boundary_for_cycle(current_now, cycle_id, schedule)
                    .is_some_and(|b| b.timestamp() / 60 == slot_now.timestamp() / 60);
            if !is_valid_boundary {
                return Ok(None);
            }
            (slot_now, slot_minute_key)
        } else {
            if current_phase != SeasonPhase::Active {
                return Ok(None);
            }
            // 排他待ちで次の定期枠へ進んだ場合も、最新の対象枠へ再解決して消化済みキー・Tick番号・ブーストを一致させる
            let Some(resolved_slot_now) = self.resolve_catchup_active_slot_at(
                current_now,
                rules,
                phase_override,
                offset,
                cycle_id,
            ) else {
                return Ok(None);
            };
            let resolved_slot_mk = resolved_slot_now.timestamp() / 60;
            // 候補選定時より過去の枠へは戻さない（上限到達後の後続枠を誤って直接指定された場合は拒否する）
            if resolved_slot_mk < slot_minute_key {
                return Ok(None);
            }
            (resolved_slot_now, resolved_slot_mk)
        };
        // 再起動やロック待ちで旧マップ・補完禁止境界より前の定期更新（終了境界Tick含む）を補完しない。
        if self
            .map_regenerated_at
            .read()
            .is_some_and(|reset| effective_slot_minute_key <= reset.timestamp() / 60)
        {
            return Ok(None);
        }
        if self
            .tick_catchup_min_minute
            .read()
            .is_some_and(|min_mk| effective_slot_minute_key < min_mk)
        {
            return Ok(None);
        }
        // action_mutex 内で最新ルールと再解決済みスロットから 60 分モード用 hour_key を決定し TOCTOU 競合を防ぐ
        let effective_hour_key = if rules.tick_interval_minutes.max(1) == 60 {
            Some((
                effective_slot_now.timestamp() / 3600,
                effective_slot_now.hour(),
            ))
        } else {
            None
        };
        if let Some((bucket, hour)) = effective_hour_key {
            let expected = format!("{}:{}", bucket, hour);
            if load_setting_strict(&self.pool, "last_tick_hour")
                .await
                .map_err(|e| format!("last_tick_hour 読み込み失敗: {}", e))?
                .is_some_and(|v| {
                    crate::runtime::tasks::parse_hour_key(&v)
                        .is_some_and(|(saved_bucket, _)| saved_bucket >= bucket)
                        || v.trim() == expected
                })
            {
                return Ok(None);
            }
        }
        if load_setting_strict(&self.pool, "last_tick_minute")
            .await
            .map_err(|e| format!("last_tick_minute 読み込み失敗: {}", e))?
            .and_then(|s| s.trim().parse::<i64>().ok())
            .is_some_and(|saved| saved >= effective_slot_minute_key)
        {
            return Ok(None);
        }
        let summary = self
            .execute_tick_locked(
                action_guard,
                false,
                allow_when_frozen_boundary,
                Some(effective_slot_minute_key),
                effective_hour_key,
                Some(current_now),
                Some(effective_slot_now),
                None,
            )
            .await?;
        Ok(Some(summary))
    }
}

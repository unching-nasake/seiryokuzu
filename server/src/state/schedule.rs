use super::*;

/// マップ再生成の失敗理由
#[derive(Debug)]
pub enum RegenerateMapError {
    /// 管理画面での確認後、または新マップ生成中に盤面が切り替わった
    BoardChanged,
    /// `require_empty_users = true` 指定時に登録済みユーザーが存在した
    UsersExist(i64),
    /// ロック・TX取得後の管理者再認可に失敗した
    AuthFailed(crate::api::admin::AdminWriteAuthError),
    /// その他のバリデーション・DB・生成エラー
    Other(String),
}

impl From<String> for RegenerateMapError {
    fn from(msg: String) -> Self {
        Self::Other(msg)
    }
}

// 新規生成時のみチャンクを抽出する。既存盤面の描画者情報はそのまま保持する。
async fn prepare_map(
    params: MapGenParams,
    existing: Option<Board>,
) -> Result<(Board, Option<Vec<Vec<u8>>>, Vec<u8>), String> {
    tokio::task::spawn_blocking(move || {
        let (board, chunks) = match existing {
            Some(board) => (board, None),
            None => {
                let board = build_new_board_in_memory(&params)?;
                let _ = board.take_dirty_chunks();
                let _ = board.take_painter_dirty_chunks();
                let chunks = (0..board.total_chunks)
                    .map(|id| board.extract_chunk_bytes(id))
                    .collect();
                (board, Some(chunks))
            }
        };
        let raw = board.as_bytes_le().into_owned();
        Ok((board, chunks, raw))
    }).await.map_err(|e| format!("盤面準備タスク失敗: {}", e))?
}

pub(crate) struct AllianceResume {
    supply: Option<crate::board::SupplyTickSyncPlan>,
    broken: Vec<i64>,
}

impl AppState {
    // 開催の保存と同じTXで、復元した盤面の途中加盟国だけを補完する。
    pub(crate) async fn prepare_alliance_resume(
        &self, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, season: i64,
        phase: SeasonPhase, tick: u32,
    ) -> Result<Option<AllianceResume>, sqlx::Error> {
        let board = (season, self.map_generation.load(Ordering::Acquire));
        if phase != SeasonPhase::Active || *self.pending_alliance_sync.read() != Some(board) {
            return Ok(None);
        }
        let (supply, broken) = crate::api::reconcile_alliance_wars(self, tx, season, tick).await?;
        Ok(Some(AllianceResume { supply, broken }))
    }

    // コミット失敗なら補完待ちを残し、次回の開催で再試行する。
    pub(crate) fn publish_alliance_resume(&self, resume: Option<AllianceResume>) {
        let Some(resume) = resume else { return };
        *self.pending_alliance_sync.write() = None;
        crate::api::publish_alliance_supply(self, resume.supply);
        self.invalidate_factions_cache();
        self.broadcast_event_frame(encode_event_json(&serde_json::json!({
            "type": "alliance_changed", "protection_broken_faction_ids": resume.broken
        }).to_string()));
    }

    pub fn current_season_id(&self) -> i64 {
        self.season_id.load(Ordering::Acquire)
    }

    pub fn current_cycle_id(&self) -> i64 {
        self.season_cycle_id.load(Ordering::Acquire)
    }

    pub fn current_schedule(&self) -> SeasonSchedule {
        SeasonSchedule::from_rules(self.current_game_rules())
    }

    pub fn current_map_params(&self) -> MapGenParams {
        *self.map_params.read()
    }

    pub fn current_ap_config(&self) -> ApConfig {
        *self.ap_config.read()
    }

    /// 指定 Tick 時点で終盤APブーストが発動中か判定する
    pub fn is_endgame_boost_at_tick(ap_cfg: ApConfig, max_ticks: u32, cur_tick: u32) -> bool {
        if ap_cfg.endgame_threshold_pct == 0 || ap_cfg.endgame_ap_multiplier <= 1.0 {
            return false;
        }
        // 上限到達後は凍結の確定を待っている間も、補充や新たな発動はない。
        if cur_tick >= max_ticks {
            return false;
        }
        let remaining = u64::from(max_ticks - cur_tick);
        remaining * 100 <= u64::from(max_ticks) * u64::from(ap_cfg.endgame_threshold_pct)
    }

    /// 新しい盤面は残り100%から始まる。旧盤面の進行度や凍結状態は参照しない。
    pub(crate) fn initial_endgame_boost(&self, phase: SeasonPhase, max_ticks: u32) -> bool {
        phase == SeasonPhase::Active
            && Self::is_endgame_boost_at_tick(self.current_ap_config(), max_ticks, 0)
    }

    /// 自動日程では自然終了までに到達できるTickと設定上限の早い方を使う。
    pub fn endgame_boost_for_tick(
        &self,
        ap_cfg: ApConfig,
        rules: GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        cycle: i64,
        offset: u32,
        tick: u32,
    ) -> bool {
        let limit = if phase_override.is_some() {
            rules.max_ticks
        } else {
            // 自然凍結時の表示にかかわらず、開催中に手動で進めた分も到達可能数に含める。
            let schedule = SeasonSchedule::from_rules(rules);
            schedule.max_ticks(cycle)
                .saturating_sub(self.ticks_before_regeneration(cycle, schedule))
                .saturating_add(offset)
                .min(rules.max_ticks)
        };
        Self::is_endgame_boost_at_tick(ap_cfg, limit, tick)
    }

    /// 指定時刻時点で終盤APブースト（残りN% Tick）が発動中か判定する
    pub fn is_endgame_ap_boost_active_at(&self, now: chrono::DateTime<Utc>) -> bool {
        self.endgame_boost_with_config_at(now, self.current_ap_config())
    }

    pub fn endgame_boost_with_config_at(&self, now: chrono::DateTime<Utc>, ap_cfg: ApConfig) -> bool {
        if self.phase_at(now) != SeasonPhase::Active {
            return false;
        }
        let rules = self.current_game_rules();
        let phase_override = self.current_phase_override();
        let offset = *self.manual_tick_offset.read();
        let cycle = self.current_cycle_id();
        let tick = self.actual_tick_number_with_for_cycle_at(now, rules, phase_override, offset, cycle);
        self.endgame_boost_for_tick(ap_cfg, rules, phase_override, cycle, offset, tick)
    }

    #[cfg(test)]
    pub fn is_endgame_ap_boost_active(&self) -> bool {
        self.is_endgame_ap_boost_active_at(Utc::now())
    }

    /// 指定時刻時点の実効 (max_ap, refill_min, refill_max) を返す
    pub fn effective_ap_bounds_at(&self, now: chrono::DateTime<Utc>) -> (i64, i64, i64) {
        let ap_cfg = self.current_ap_config();
        ap_cfg.effective_bounds(self.is_endgame_ap_boost_active_at(now))
    }

    pub fn effective_max_ap(&self) -> i64 {
        self.effective_ap_bounds_at(Utc::now()).0
    }

    pub fn current_cost_config(&self) -> CostConfig {
        *self.cost_config.read()
    }

    pub fn current_game_rules(&self) -> GameRulesConfig {
        *self.game_rules.read()
    }

    pub fn current_game_title(&self) -> String {
        self.game_title.read().clone()
    }

    pub fn current_point_unit(&self) -> String {
        self.point_unit.read().clone()
    }

    pub fn current_faction_name_max_len(&self) -> usize {
        self.faction_name_max_len.load(Ordering::Acquire)
    }

    pub fn refill_anchor_utc(&self, schedule: SeasonSchedule) -> chrono::DateTime<Utc> {
        cycle_start_utc(self.current_cycle_id(), schedule)
    }

    /// 指定時刻における次回 AP 補充（次回 Tick）時刻の Unix 秒を返す（非Active・次が最終凍結・開催帯外の場合は 0）
    pub fn next_refill_unix_at(&self, now: chrono::DateTime<Utc>) -> i64 {
        if self.phase_at(now) != SeasonPhase::Active {
            return 0;
        }
        let rules = self.current_game_rules();
        let rem_ticks = rules.max_ticks.saturating_sub(self.actual_tick_number_at(now));
        if rem_ticks <= 1 {
            return 0;
        }
        let schedule = SeasonSchedule::from_rules(rules);
        let cycle_id = self.current_cycle_id();
        let is_manual_override = self.phase_override.read().is_some();
        let anchor = self.refill_anchor_utc(schedule);
        let cand_dt = next_scheduled_tick(now, rules.tick_interval_minutes, anchor);
        if !is_manual_override
            && compute_phase_jst_for_cycle(cand_dt, cycle_id, schedule) != SeasonPhase::Active
        {
            return 0;
        }
        cand_dt.timestamp()
    }

    /// 指定時刻における現在開催中シーズンの終了予定時刻（Unix 秒）を返す（非Active時は 0）
    pub fn season_end_unix_at(&self, now: chrono::DateTime<Utc>) -> i64 {
        if self.phase_at(now) != SeasonPhase::Active {
            return 0;
        }
        let rules = self.current_game_rules();
        let rem_ticks = rules.max_ticks.saturating_sub(self.actual_tick_number_at(now));
        if rem_ticks == 0 {
            return now.timestamp();
        }
        let schedule = SeasonSchedule::from_rules(rules);
        let cycle_id = self.current_cycle_id();
        let interval = rules.tick_interval_minutes.max(1);
        let is_manual_override = self.phase_override.read().is_some();
        let anchor = self.refill_anchor_utc(schedule);
        let next_tick_dt = next_scheduled_tick(now, interval, anchor);
        let extra_minutes = (rem_ticks.saturating_sub(1) as i64).saturating_mul(interval as i64);
        let max_ticks_end_unix =
            (next_tick_dt + chrono::Duration::minutes(extra_minutes)).timestamp();
        if is_manual_override {
            return max_ticks_end_unix;
        }
        let natural_end_unix = crate::season::cycle_end_utc(cycle_id, schedule).timestamp();
        max_ticks_end_unix.min(natural_end_unix)
    }

    /// 指定時刻における次回開催予定時刻（Unix 秒）を返す（開催中・予定未定時は None）
    pub fn next_season_start_unix_at(&self, now: chrono::DateTime<Utc>) -> Option<i64> {
        let phase = self.phase_at(now);
        let override_phase = *self.phase_override.read();
        match (phase, override_phase) {
            (SeasonPhase::Preparation, Some(SeasonPhase::Preparation)) => {
                let ts = self.prep_auto_start_at.load(Ordering::Acquire);
                (ts > 0).then_some(ts)
            }
            (SeasonPhase::Preparation, None) => Some(self.refill_anchor_utc(self.current_schedule()).timestamp()),
            (SeasonPhase::Frozen, None) => Some(cycle_start_utc(self.current_cycle_id() + 1, self.current_schedule()).timestamp()),
            _ => None,
        }
    }

    /// 指定時刻における現在のゲームフェーズを返す（自動凍結・手動フェーズ上書きを優先）
    pub fn phase_at(&self, now: chrono::DateTime<Utc>) -> SeasonPhase {
        // 最大ティック到達による自動凍結は手動「開催」設定中も優先する（手動フェーズ切替APIで0にクリアされる）
        if self.auto_frozen_season_id.load(Ordering::Acquire) == self.current_season_id() {
            return SeasonPhase::Frozen;
        }
        if let Some(ov) = *self.phase_override.read() {
            return ov;
        }
        compute_phase_jst_for_cycle(now, self.current_cycle_id(), self.current_schedule())
    }

    pub fn current_phase(&self) -> SeasonPhase {
        self.phase_at(Utc::now())
    }

    pub fn current_phase_override(&self) -> Option<SeasonPhase> {
        *self.phase_override.read()
    }

    pub fn current_prep_auto_start_at(&self) -> Option<i64> {
        if *self.phase_override.read() == Some(SeasonPhase::Preparation) {
            let ts = self.prep_auto_start_at.load(Ordering::Acquire);
            if ts > 0 {
                return Some(ts);
            }
        }
        None
    }

    /// 手動「準備フェーズ」固定中に指定開幕時刻へ到達した場合、phase_override を解除して自動判定（開催フェーズ）へ移行する
    #[cfg(test)]
    pub async fn release_preparation_override_if_due(
        &self,
        now: chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        self.release_preparation_override_if_due_with_clock(|| now)
            .await
    }

    pub async fn release_preparation_override_if_due_with_clock(
        &self,
        clock: impl Fn() -> chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        // 毎秒の不要なロック取得を避けるため高速事前チェックを行う
        let pre_now = clock();
        let due_at = self.prep_auto_start_at.load(Ordering::Acquire);
        if due_at <= 0 || pre_now.timestamp() < due_at {
            return Ok(false);
        }
        if *self.phase_override.read() != Some(SeasonPhase::Preparation) {
            return Ok(false);
        }

        let _action_guard = self.action_mutex.lock().await;
        // 期番号と暦に連動するルールを、タイムラプスなどの読み取りと同時に切り替えない。
        let _lifecycle_guard = self.season_lifecycle_lock.write().await;
        // ロック待ちで分をまたいでも補完禁止境界が古くならないよう、排他取得後に時刻を再取得する
        let now = clock();
        let due_at = self.prep_auto_start_at.load(Ordering::Acquire);
        if due_at <= 0 || now.timestamp() < due_at {
            return Ok(false);
        }
        if *self.phase_override.read() != Some(SeasonPhase::Preparation) {
            return Ok(false);
        }
        let season_id = self.current_season_id();
        if self.auto_frozen_season_id.load(Ordering::Acquire) == season_id {
            return Ok(false);
        }

        let old_rules = self.current_game_rules();
        let ap_cfg = self.current_ap_config();
        let schedule = SeasonSchedule::from_rules(old_rules);
        let prev_phase = self.phase_at(now);
        let current_cycle = self.current_cycle_id();
        // 現盤面で開幕するのは予約した期まで。長期停止で過ぎた後続の期は通常の切替対象に残す。
        let due = chrono::DateTime::from_timestamp(due_at, 0)
            .ok_or("準備フェーズの開幕予定時刻が不正です")?;
        let synced_cycle_id = current_cycle.max(compute_cycle_id(due, schedule));
        let rules = old_rules.for_cycle(current_cycle, synced_cycle_id);
        // 準備フェーズの自動開幕時は常に0ティックから開始する
        let new_offset = 0;
        let next_tick = self.actual_tick_number_with_for_cycle_at(
            now,
            rules,
            None,
            new_offset,
            synced_cycle_id,
        );
        let natural_phase = compute_phase_jst_for_cycle(now, synced_cycle_id, schedule);
        let can_auto_freeze = natural_phase != SeasonPhase::Frozen;
        let new_auto_frozen_season_id = if can_auto_freeze && next_tick >= rules.max_ticks {
            season_id
        } else {
            0
        };
        let next_phase = if new_auto_frozen_season_id == season_id {
            SeasonPhase::Frozen
        } else {
            natural_phase
        };

        let next_is_auto_schedule = new_auto_frozen_season_id != season_id;
        let prev_boost_active = self.endgame_boost_active.load(Ordering::Acquire);
        let next_boost_active = next_phase == SeasonPhase::Active
            && self.endgame_boost_for_tick(ap_cfg, rules, None, synced_cycle_id, new_offset, next_tick);
        let effective_max_ap = ap_cfg.effective_bounds(next_boost_active).0;
        let entering_natural_frozen_without_active =
            next_is_auto_schedule && next_phase == SeasonPhase::Frozen;
        let next_catchup_min = ((prev_phase != SeasonPhase::Active && next_phase == SeasonPhase::Active)
            || entering_natural_frozen_without_active)
            .then(|| self.next_tick_catchup_min_minute(now));

        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("準備フェーズ自動開幕TX開始失敗: {}", e))?;
        sqlx::query("DELETE FROM game_settings WHERE key IN ('phase_override', 'prep_auto_start_at')")
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("phase_override / prep_auto_start_at 削除失敗: {}", e))?;
        save_setting_tx(&mut tx, "manual_tick_offset", &new_offset.to_string()).await?;
        save_setting_tx(
            &mut tx,
            "auto_frozen_season_id",
            &new_auto_frozen_season_id.to_string(),
        )
        .await?;
        save_setting_tx(&mut tx, "last_active_cycle_id", &synced_cycle_id.to_string()).await?;
        if rules != old_rules {
            crate::db::save_game_rules_tx(&mut tx, &rules).await?;
        }
        if prev_phase != next_phase {
            let phase_label = match next_phase {
                SeasonPhase::Preparation => "準備",
                SeasonPhase::Active => "開催",
                SeasonPhase::Frozen => "凍結（結果発表）",
            };
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "システム", 0, "system", &format!("フェーズ移行 → {}", phase_label)),
            )
            .await
            .map_err(|e| format!("準備フェーズ自動開幕ログ記録失敗: {}", e))?;
        }
        if !prev_boost_active && next_boost_active {
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(season_id, 0, "システム", 0, "system", &ap_cfg.endgame_boost_log_summary()),
            )
            .await
            .map_err(|e| format!("準備フェーズ自動開幕ブーストログ記録失敗: {}", e))?;
        }
        if next_boost_active != prev_boost_active {
            save_setting_tx(
                &mut tx,
                "endgame_boost_active",
                if next_boost_active { "1" } else { "0" },
            )
            .await?;
        }
        if let Some(min_mk) = next_catchup_min {
            save_setting_tx(&mut tx, "tick_catchup_min_minute", &min_mk.to_string()).await?;
        }
        save_setting_tx(
            &mut tx,
            "last_synced_phase",
            &format_synced_phase_setting(season_id, next_phase),
        )
        .await?;
        let recovered = self.prepare_alliance_resume(&mut tx, season_id, next_phase, next_tick)
            .await.map_err(|e| format!("同盟戦の再開失敗: {e}"))?;
        tx.commit()
            .await
            .map_err(|e| format!("準備フェーズ自動開幕TXコミット失敗: {}", e))?;
        self.publish_alliance_resume(recovered);

        *self.phase_override.write() = None;
        self.prep_auto_start_at.store(0, Ordering::Release);
        *self.manual_tick_offset.write() = new_offset;
        self.auto_frozen_season_id
            .store(new_auto_frozen_season_id, Ordering::Release);
        *self.game_rules.write() = rules;
        self.season_cycle_id.store(synced_cycle_id, Ordering::Release);
        self.endgame_boost_active
            .store(next_boost_active, Ordering::Release);
        self.tick_schedule_reset_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(min_mk) = next_catchup_min {
            *self.tick_catchup_min_minute.write() = Some(min_mk);
        }
        if prev_phase != next_phase || next_is_auto_schedule {
            self.record_committed_phase(season_id, next_phase, next_is_auto_schedule);
        }

        self.broadcast_phase_sync(
            self.phase_at(now),
            self.tick_number_at(now),
            AP_UNCHANGED,
            self.next_refill_unix_at(now),
            season_id,
        );
        if next_boost_active != prev_boost_active {
            let boost_event = serde_json::json!({
                "type": "endgame_boost_updated",
                "effective_max_ap": effective_max_ap,
                "endgame_boost": next_boost_active,
            });
            self.broadcast_event_frame(encode_event_json(&boost_event.to_string()));
        }
        Ok(true)
    }

    /// 指定時刻基準でルール変更・フェーズ上書き切替時に引き継ぐべき manual_tick_offset を算出する純粋関数（メモリ書換なし）
    pub fn compute_synced_tick_offset_for_mode_change_at(
        &self,
        now: chrono::DateTime<Utc>,
        next_rules: GameRulesConfig,
        next_override: Option<SeasonPhase>,
    ) -> u32 {
        self.compute_synced_tick_offset_for_mode_change_for_cycle_at(
            now,
            next_rules,
            next_override,
            self.current_cycle_id(),
        )
    }

    /// 切替後の cycle_id を明示指定して manual_tick_offset を算出する純粋関数（メモリ書換なし）
    pub fn compute_synced_tick_offset_for_mode_change_for_cycle_at(
        &self,
        now: chrono::DateTime<Utc>,
        next_rules: GameRulesConfig,
        next_override: Option<SeasonPhase>,
        next_cycle_id: i64,
    ) -> u32 {
        let cur_rules = self.current_game_rules();
        let cur_schedule = SeasonSchedule::from_rules(cur_rules);
        let cur_cycle_id = self.current_cycle_id();
        let natural_phase = compute_phase_jst_for_cycle(now, cur_cycle_id, cur_schedule);
        let was_automatic = self.current_phase_override().is_none();
        let naturally_frozen = was_automatic && natural_phase == SeasonPhase::Frozen;
        let next_schedule = SeasonSchedule::from_rules(next_rules);
        if naturally_frozen
            && next_override.is_none()
            && next_cycle_id == cur_cycle_id
            && next_schedule == cur_schedule
        {
            // 同じ自動日程の保存では、暦上の終了値から手動分を逆算しない。
            return *self.manual_tick_offset.read();
        }

        let auto_frozen =
            self.auto_frozen_season_id.load(Ordering::Acquire) == self.current_season_id();
        if next_override == Some(SeasonPhase::Preparation) {
            return 0;
        }
        if was_automatic && auto_frozen && next_override.is_some() {
            // 自動凍結後の経過時間を手動の進行分として保存しない。
            return cur_rules.max_ticks;
        }
        let prev_tick = if naturally_frozen
            && self.ticks_before_regeneration(cur_cycle_id, cur_schedule) == 0
        {
            // 開幕前の再生成も未再生成と同じく、暦上の完了値を手動開催に持ち込まない。
            *self.manual_tick_offset.read()
        } else {
            self.actual_tick_number_at(now)
        };

        if next_override.is_some() {
            prev_tick
        } else {
            let next_natural = compute_phase_jst_for_cycle(now, next_cycle_id, next_schedule);
            if next_natural == SeasonPhase::Preparation {
                return if auto_frozen { prev_tick } else { 0 };
            }
            let base = compute_tick_number_for_cycle(now, next_natural, next_cycle_id, next_schedule)
                .saturating_sub(self.ticks_before_regeneration(next_cycle_id, next_schedule));
            prev_tick.saturating_sub(base)
        }
    }

    /// 再生成時に経過済みだった暦上のTick数。開幕前や最初の定期更新前は0。
    pub(super) fn ticks_before_regeneration(&self, cycle: i64, schedule: SeasonSchedule) -> u32 {
        let Some(reset) = *self.map_regenerated_at.read() else {
            return 0;
        };
        let reset_phase = compute_phase_jst_for_cycle(reset, cycle, schedule);
        compute_tick_number_for_cycle(reset, reset_phase, cycle, schedule)
    }

    /// 指定時刻・ルール・フェーズ上書き・オフセットを前提とした実ティック番号を返す
    pub fn actual_tick_number_with_at(
        &self,
        now: chrono::DateTime<Utc>,
        rules: GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
    ) -> u32 {
        self.actual_tick_number_with_for_cycle_at(
            now,
            rules,
            phase_override,
            offset,
            self.current_cycle_id(),
        )
    }

    /// 参照する cycle_id を明示指定して実ティック番号を返す
    pub fn actual_tick_number_with_for_cycle_at(
        &self,
        now: chrono::DateTime<Utc>,
        rules: GameRulesConfig,
        phase_override: Option<SeasonPhase>,
        offset: u32,
        cycle_id: i64,
    ) -> u32 {
        if phase_override == Some(SeasonPhase::Preparation) {
            return 0;
        }
        if phase_override.is_some() {
            return offset;
        }
        let schedule = SeasonSchedule::from_rules(rules);
        let natural_phase = compute_phase_jst_for_cycle(now, cycle_id, schedule);
        if natural_phase == SeasonPhase::Preparation {
            // 自動凍結を維持している間は設定保存時にも進行を失わない。
            return if self.auto_frozen_season_id.load(Ordering::Acquire) == self.current_season_id() {
                offset
            } else {
                0
            };
        }
        let deducted = self.ticks_before_regeneration(cycle_id, schedule);
        let base = compute_tick_number_for_cycle(now, natural_phase, cycle_id, schedule)
            .saturating_sub(deducted);
        if natural_phase == SeasonPhase::Frozen {
            // 自然終了でも開催中と同じ手動進行分を含め、設定上限で確定する。
            return base.saturating_add(offset).min(rules.max_ticks);
        }
        base.saturating_add(offset)
    }

    /// 指定時刻基準で自動凍結による表示上の終了Tick固定を適用しない実ティック番号を返す
    pub fn actual_tick_number_at(&self, now: chrono::DateTime<Utc>) -> u32 {
        let rules = self.current_game_rules();
        let phase_override = *self.phase_override.read();
        let offset = *self.manual_tick_offset.read();
        self.actual_tick_number_with_at(now, rules, phase_override, offset)
    }

    /// 自動凍結による表示上の終了Tick固定を適用しない実ティック番号を返す
    #[cfg(test)]
    pub fn actual_tick_number(&self) -> u32 {
        self.actual_tick_number_at(Utc::now())
    }

    /// 指定時刻における現在の表示用ティック番号を返す
    pub fn tick_number_at(&self, now: chrono::DateTime<Utc>) -> u32 {
        let phase = self.phase_at(now);
        if phase == SeasonPhase::Preparation {
            return 0;
        }
        let rules = self.current_game_rules();
        if self.auto_frozen_season_id.load(Ordering::Acquire) == self.current_season_id() {
            return rules.max_ticks;
        }
        self.actual_tick_number_at(now)
    }

    pub fn current_tick_number(&self) -> u32 {
        self.tick_number_at(Utc::now())
    }

    /// 管理者操作によるマップ再生成（テスト用ヘルパー。本番APIは `regenerate_map_with_guard` を使用）
    #[cfg(test)]
    pub async fn regenerate_map(&self, params: MapGenParams) -> Result<MapGenParams, String> {
        self.regenerate_map_with_guard(params, false)
            .await
            .map_err(|e| match e {
                RegenerateMapError::BoardChanged => "盤面が切り替わりました".into(),
                RegenerateMapError::UsersExist(cnt) => {
                    format!("登録済みアカウントが {} 件存在します", cnt)
                }
                RegenerateMapError::AuthFailed(err) => format!("{:?}", err),
                RegenerateMapError::Other(msg) => msg,
            })
    }

    /// 管理者操作によるマップ再生成（`require_empty_users` 指定時はユーザー0件を原子的に検証）
    #[cfg(test)]
    pub async fn regenerate_map_with_guard(
        &self,
        params: MapGenParams,
        require_empty_users: bool,
    ) -> Result<MapGenParams, RegenerateMapError> {
        self.regenerate_map_with_clock_and_session(params, require_empty_users, Utc::now, None, None)
            .await
    }

    pub(crate) async fn regenerate_map_with_guard_and_session(
        &self,
        params: MapGenParams,
        require_empty_users: bool,
        expected_generation: Option<&str>,
        admin_session: &crate::api::admin::AdminSessionGuard,
    ) -> Result<MapGenParams, RegenerateMapError> {
        self.regenerate_map_with_clock_and_session(
            params,
            require_empty_users,
            Utc::now,
            Some(admin_session),
            expected_generation,
        )
        .await
    }

    #[cfg(test)]
    pub(crate) async fn regenerate_map_with_clock(
        &self,
        params: MapGenParams,
        require_empty_users: bool,
        clock: impl Fn() -> chrono::DateTime<Utc>,
    ) -> Result<MapGenParams, RegenerateMapError> {
        self.regenerate_map_with_clock_and_session(params, require_empty_users, clock, None, None)
            .await
    }

    pub(crate) async fn regenerate_map_with_clock_and_session(
        &self,
        params: MapGenParams,
        require_empty_users: bool,
        clock: impl Fn() -> chrono::DateTime<Utc>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
        expected_generation: Option<&str>,
    ) -> Result<MapGenParams, RegenerateMapError> {
        params.validate()?;

        if require_empty_users {
            let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
                .fetch_one(&self.pool)
                .await
                .map_err(|e| format!("ユーザー件数確認失敗: {}", e))?;
            if user_count > 0 {
                return Err(RegenerateMapError::UsersExist(user_count));
            }
        }

        let generation = self.map_generation.load(Ordering::Acquire);
        let (new_board, chunks, tl_raw_bytes) = prepare_map(params, None).await?;
        let (tl_raw_arc, tl_initial_gz) =
            super::tick_exec::compress_initial_timelapse_frame(tl_raw_bytes).await?;
        #[cfg(test)]
        self.record_admin_lock_wait();
        let action_guard = self.action_mutex.lock().await;
        if self.map_generation.load(Ordering::Acquire) != generation {
            return Err(RegenerateMapError::BoardChanged);
        }
        let season_id = self.current_season_id();

        // タイムラプス削除と他タスクの遅延保存・認証TXを直列化するため
        // action_mutex -> season_lifecycle_lock.write -> timelapse_write_lock -> begin_immediate の順で取得する
        let lifecycle_guard = self.season_lifecycle_lock.write().await;
        let mut tl_guard = self.timelapse_write_lock.lock().await;
        let mut tx = begin_immediate(&self.pool)
            .await
            .map_err(|e| format!("リセットTX開始失敗: {}", e))?;

        if let Some(session) = admin_session {
            crate::api::admin::verify_admin_write_session_in_tx_status(&mut tx, self, session)
                .await
                .map_err(RegenerateMapError::AuthFailed)?;
        }
        if let Some(expected) = expected_generation {
            let current = self.current_entity_generation_in_executor(&mut *tx).await
                .map_err(|e| format!("盤面世代取得失敗: {e}"))?;
            if expected != current {
                return Err(RegenerateMapError::BoardChanged);
            }
        }

        if require_empty_users {
            // 盤面生成中に新規登録が割り込んだ TOCTOU を防ぐため、同一TX内で再確認する
            let user_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| format!("リセットTX内ユーザー件数確認失敗: {}", e))?;
            if user_count > 0 {
                return Err(RegenerateMapError::UsersExist(user_count));
            }
        }

        persist_board_chunks_in_tx(&mut tx, season_id, &params, &chunks.expect("新規盤面")).await?;

        reset_season_entities_in_tx(&mut tx).await?;

        sqlx::query("DELETE FROM player_logs WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("行動ログリセット失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_frames WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_faction_names WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス勢力名履歴削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_faction_colors WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス勢力色履歴削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_alliances WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス同盟履歴削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_diplomacy_snapshots WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス外交スナップショット削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_events WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("タイムラプス出来事履歴削除失敗: {}", e))?;

        sqlx::query("DELETE FROM timelapse_pending_captures WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("未確定タイムラプス削除失敗: {}", e))?;

        sqlx::query("DELETE FROM faction_history WHERE season_id = ?")
            .bind(season_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("勢力履歴削除失敗: {}", e))?;

        let reset = clock();
        save_setting_tx(&mut tx, "map_regenerated_at", &reset.timestamp().to_string()).await?;
        save_setting_tx(&mut tx, "manual_tick_offset", "0").await?;
        save_setting_tx(&mut tx, "point_settlement_elapsed_ticks", "0").await?;
        save_setting_tx(&mut tx, "auto_frozen_season_id", "0").await?;
        save_setting_tx(&mut tx, "last_active_season_id", &season_id.to_string()).await?;
        let rules = self.current_game_rules();
        let phase_override = self.current_phase_override();
        let next_phase = phase_override.unwrap_or_else(|| {
            compute_phase_jst_for_cycle(reset, self.current_cycle_id(), self.current_schedule())
        });
        let start_boost = self.initial_endgame_boost(next_phase, rules.max_ticks);
        save_setting_tx(&mut tx, "endgame_boost_active", if start_boost { "1" } else { "0" }).await?;
        save_setting_tx(
            &mut tx,
            "last_synced_phase",
            &format_synced_phase_setting(season_id, next_phase),
        )
        .await?;
        sqlx::query("DELETE FROM game_settings WHERE key IN ('last_tick_hour', 'last_tick_minute', 'tick_catchup_min_minute')")
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("last_tick_hour / last_tick_minute リセット失敗: {}", e))?;

        let log_detail = format!(
            "マップ再生成（{}×{} / seed:{}）",
            params.width, params.height, params.seed
        );
        insert_player_log(&mut *tx, PlayerLogInput::new(season_id, 0, "管理者", 0, "system", &log_detail))
        .await
        .map_err(|e| format!("行動ログ記録失敗: {}", e))?;

        let tl_board_width = new_board.width;
        let tl_board_height = new_board.height;
        let initial_frame_id = super::tick_exec::insert_initial_timelapse_frame_in_tx(
            &mut tx,
            season_id,
            tl_board_width,
            tl_board_height,
            &tl_raw_arc,
            &tl_initial_gz,
            rules.max_layers,
            rules.assimilation_required_ticks,
        )
        .await?;

        tx.commit()
            .await
            .map_err(|e| format!("リセットコミット失敗: {}", e))?;
        // timelapse_write_lock 保持中に map_generation を進め、確定済み初期フレームを直前状態へ登録して
        // 旧マップの遅延保存破棄と後続撮影の順序を保証する
        let presence = self.ws_presence_lock.write();
        let expected_gen = self.publish_new_board(new_board, params, season_id);
        self.startup_timelapse_recovery_pending
            .store(false, Ordering::Release);
        self.record_committed_initial_timelapse_state(
            &mut tl_guard,
            season_id,
            expected_gen,
            tl_board_width,
            tl_board_height,
            initial_frame_id,
            tl_raw_arc,
        );
        drop(tl_guard);

        self.clear_all_season_cooldowns();
        drop(presence);

        self.clear_snapshot_cache();
        self.invalidate_factions_cache();

        *self.map_regenerated_at.write() = Some(reset);
        *self.tick_catchup_min_minute.write() = None;
        *self.manual_tick_offset.write() = 0;
        self.point_settlement_elapsed_ticks.store(0, Ordering::Release);
        self.auto_frozen_season_id.store(0, Ordering::Release);
        self.endgame_boost_active.store(start_boost, Ordering::Release);
        self.tick_schedule_reset_gen.fetch_add(1, Ordering::AcqRel);

        // コミット中に開幕・終了をまたいだ場合は、保存したフェーズから監視側で遷移を処理する。
        self.record_committed_phase(season_id, next_phase, phase_override.is_none());
        self.broadcast_board_reset("map_regenerated", reset, next_phase);

        drop(lifecycle_guard);
        drop(action_guard);

        Ok(params)
    }

    /// DBコミット後、タイムラプスの書き込みを止めたまま、盤面と識別情報を同時に公開する。
    /// マス照会やスナップショットは同じ盤面ロックで世代と内容を取得する。
    fn publish_new_board(&self, board: Board, params: MapGenParams, season_id: i64) -> u64 {
        // 盤面ロック待ちの間も旧ユーザーのセッションは失効させる。管理者セッションは維持する。
        self.reset_account_presence(self.map_generation.load(Ordering::Acquire) + 1);
        self.invalidate_all_user_sessions();
        let mut current = self.board.write();
        *current = board;
        *self.map_params.write() = params;
        self.season_id.store(season_id, Ordering::Release);
        // 手動再生成・自動切替とも reset_season_entities_in_tx が永続世代を一度進める。
        let generation = self.persistent_board_generation.load(Ordering::Acquire);
        self.persistent_board_generation.store(generation.saturating_add(1), Ordering::Release);
        self.bump_encirclement_port_seas_version();
        self.faction_port_seas_cache.clear();
        self.faction_port_seas_versions.clear();
        self.bump_board_version_n(1);
        *self.pending_alliance_sync.write() = None;
        self.map_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 盤面差し替え後、action_mutexを解放する前に保存時点の設定と予定をまとめて通知する。
    fn broadcast_board_reset(&self, kind: &str, reset: chrono::DateTime<Utc>, phase: SeasonPhase) {
        let season_id = self.current_season_id();
        let params = self.current_map_params();
        let boost = self.endgame_boost_active.load(Ordering::Acquire);
        self.record_synced_phase(season_id, phase);
        let event = serde_json::json!({
            "type": kind,
            "season_id": season_id,
            "season_number": self.current_cycle_id(),
            "season_start_unix": self.refill_anchor_utc(self.current_schedule()).timestamp(),
            "max_ticks": self.current_game_rules().max_ticks,
            "next_tick_unix": self.next_refill_unix_at(reset),
            "season_end_unix": self.season_end_unix_at(reset),
            "next_season_start_unix": self.next_season_start_unix_at(reset),
            "endgame_boost": boost,
            "effective_max_ap": self.current_ap_config().effective_bounds(boost).0,
            "board_width": params.width,
            "board_height": params.height,
            "map_params": params,
            "phase": phase,
        });
        self.broadcast_event_frame(encode_event_json(&event.to_string()));
    }

    /// 呼び出し側で db_backup_lock を保持し、未保存の更新を先に確定したうえで公開前失敗と公開後失敗を型で区別してバックアップを作成する。
    pub(crate) async fn create_db_backup_classified(
        &self,
    ) -> Result<crate::db::BackupCreateOutcome, crate::db::BackupCreateError> {
        let mut shutdown_rx = self.subscribe_shutdown();
        if *shutdown_rx.borrow() {
            return Err(crate::db::BackupCreateError::PrePublish(
                "シャットダウン中のためバックアップを中止しました".into(),
            ));
        }
        {
            let action_guard = tokio::select! {
                biased;
                _ = async {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                } => {
                    return Err(crate::db::BackupCreateError::PrePublish(
                        "シャットダウン要求によりバックアップ前フラッシュ待機を中断しました".into(),
                    ));
                }
                guard = self.action_mutex.lock() => guard,
            };
            self.flush_dirty_chunks_locked()
                .await
                .map_err(|e| crate::db::BackupCreateError::PrePublish(format!("盤面保存失敗: {e}")))?;
            drop(action_guard);
        }
        if *shutdown_rx.borrow() {
            return Err(crate::db::BackupCreateError::PrePublish(
                "シャットダウン中のためバックアップを中止しました".into(),
            ));
        }
        self.flush_pending_last_disconnected_with_shutdown(Some(&mut shutdown_rx))
            .await
            .map_err(crate::db::BackupCreateError::PrePublish)?;
        self.flush_pending_client_meta_with_shutdown(Some(&mut shutdown_rx))
            .await
            .map_err(crate::db::BackupCreateError::PrePublish)?;
        if *shutdown_rx.borrow() {
            return Err(crate::db::BackupCreateError::PrePublish(
                "シャットダウン中のためバックアップを中止しました".into(),
            ));
        }
        self.flush_access_stats()
            .await
            .map_err(|e| {
                crate::db::BackupCreateError::PrePublish(format!("アクセス統計保存失敗: {e}"))
            })?;
        if *shutdown_rx.borrow() {
            return Err(crate::db::BackupCreateError::PrePublish(
                "シャットダウン中のためバックアップを中止しました".into(),
            ));
        }
        let outcome = crate::db::create_timestamped_backup_with_shutdown_classified(
            &self.pool,
            &self.config.backup_dir,
            if cfg!(unix) { self.config.backup_keep_count } else { 0 },
            self.config.backup_instance_id.as_deref(),
            Some(&shutdown_rx),
        )
        .await?;
        // 保護情報は保存先の環境別状態ファイルに確定済み。確定失敗時はメモリキャッシュにも古い値を残さない
        if outcome.partial_reason == Some(crate::db::BackupPartialReason::ProtectionCommitFailed) {
            *self.latest_backup_filename.lock() = None;
        } else {
            *self.latest_backup_filename.lock() = Some(outcome.backup.filename.clone());
        }
        Ok(outcome)
    }

    /// 呼び出し側で db_backup_lock を保持した状態でオンラインバックアップを作成する。
    #[cfg(test)]
    pub(crate) async fn create_db_backup(&self) -> Result<crate::db::BackupCreateOutcome, String> {
        self.create_db_backup_classified()
            .await
            .map_err(crate::db::BackupCreateError::into_message)
    }

    /// 呼び出し側で db_backup_lock を保持し、新規コピーを作成せず世代整理のみを再試行する。
    pub(crate) async fn retry_db_backup_rotation(&self) -> Result<usize, String> {
        let Some(owner_id) = crate::db::load_backup_owner_id(&self.pool).await? else {
            return Err(
                "保護すべき最新バックアップが特定できないため、世代整理のみの再試行を中止しました"
                    .to_string(),
            );
        };
        let backup_dir = self.config.backup_dir.clone();
        let db_path = self.config.db_path.clone();
        let explicit_deploy_id = self.config.backup_instance_id.clone();
        let keep_count = self.config.backup_keep_count;
        let shutdown_rx = self.subscribe_shutdown();
        let (protected_name, deleted) = tokio::task::spawn_blocking(move || {
            // 名前空間単位のプロセス間排他ロック下で、停止検知しつつ保護名読込から削除完了までを一体実行する
            crate::db::rotate_backups_with_committed_protection_with_shutdown(
                &backup_dir,
                &db_path,
                &owner_id,
                explicit_deploy_id.as_deref(),
                keep_count,
                Some(&shutdown_rx),
            )
        })
        .await
        .map_err(|e| format!("バックアップ世代整理再試行タスク失敗: {e}"))??;
        *self.latest_backup_filename.lock() = Some(protected_name);
        Ok(deleted)
    }

    /// ダーティチャンクを SQLite へ非同期バッチ保存（5秒ごとの定期タスクから呼ばれる）
    pub async fn flush_dirty_chunks(&self) -> Result<usize, sqlx::Error> {
        let _action_guard = self.action_mutex.lock().await;
        self.flush_dirty_chunks_locked().await
    }

    /// 操作ロック中は保留列が変わらない。保存対象のチャンクだけログを同時確定し、失敗時は列を維持する。
    pub(crate) async fn commit_painted_chunks(
        &self,
        mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
        season: i64,
        generation: u64,
        saved: &[usize],
    ) -> Result<(), sqlx::Error> {
        if saved.is_empty() || self.pending_recolor_logs.lock().is_empty() {
            return tx.commit().await;
        }
        let many = (saved.len() > 1).then(|| saved.iter().copied().collect::<std::collections::HashSet<_>>());
        let matches = |log: &crate::state::PendingRecolorLog| {
            log.season_id == season && log.map_generation == generation
                && many.as_ref().map_or_else(|| saved.contains(&log.chunk_id), |ids| ids.contains(&log.chunk_id))
        };
        let logs: Vec<_> = self.pending_recolor_logs.lock().iter()
            .filter(|log| matches(log)).cloned().collect();
        AppState::save_recolor_logs_in_tx(&mut tx, &logs).await?;
        tx.commit().await?;
        if !logs.is_empty() {
            self.pending_recolor_logs.lock().retain(|log| !matches(log));
        }
        Ok(())
    }

    pub(crate) async fn save_recolor_logs_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        logs: &[PendingRecolorLog],
    ) -> Result<(), sqlx::Error> {
        for log in logs {
            crate::db::insert_player_log(
                &mut **tx,
                crate::db::PlayerLogInput::new(
                    log.season_id,
                    log.user_id,
                    &log.username,
                    log.faction_id,
                    "territory",
                    &log.summary,
                )
                .with_visibility(crate::db::LOG_VISIBILITY_FACTION),
            )
            .await?;
        }
        Ok(())
    }

    /// action_mutex 保持状態でダーティチャンクと保留中の再着色ログを同一TXで保存し、失敗時・キャンセル時は復元する
    pub(crate) async fn flush_dirty_chunks_locked(&self) -> Result<usize, sqlx::Error> {
        struct DirtyRestoreGuard<'a> {
            board: &'a LiveBoard,
            pending_recolor_logs_store: &'a parking_lot::Mutex<Vec<crate::state::PendingRecolorLog>>,
            dirty_ids: Vec<usize>,
            painter_dirty_ids: Vec<usize>,
            dev_dirty_ids: Vec<usize>,
            encirclement_cleared: Vec<usize>,
            pending_recolor_logs: Vec<crate::state::PendingRecolorLog>,
            armed: bool,
        }

        impl Drop for DirtyRestoreGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let board = self.board.read();
                    if !self.dirty_ids.is_empty() {
                        board.mark_chunk_dirty_ids(&self.dirty_ids);
                    }
                    if !self.painter_dirty_ids.is_empty() {
                        board.mark_painter_chunk_dirty_ids(&self.painter_dirty_ids);
                    }
                    if !self.dev_dirty_ids.is_empty() {
                        for &cid in &self.dev_dirty_ids {
                            if cid < board.total_chunks {
                                let cx = (cid % board.chunks_x) * crate::board::CHUNK_SIZE;
                                let cy = (cid / board.chunks_x) * crate::board::CHUNK_SIZE;
                                board.mark_development_chunk_dirty_internal(cx, cy);
                            }
                        }
                    }
                    if !self.encirclement_cleared.is_empty() {
                        board.restore_encirclement_cleared_cells(&self.encirclement_cleared);
                    }
                    if !self.pending_recolor_logs.is_empty() {
                        let mut store = self.pending_recolor_logs_store.lock();
                        let mut restored = std::mem::take(&mut self.pending_recolor_logs);
                        restored.append(&mut *store);
                        if restored.len() > crate::state::MAX_PENDING_RECOLOR_LOGS {
                            let excess = restored.len() - crate::state::MAX_PENDING_RECOLOR_LOGS;
                            restored.drain(0..excess);
                        }
                        *store = restored;
                    }
                }
            }
        }

        let season_id = self.current_season_id();
        let current_map_gen = self.map_generation.load(Ordering::Acquire);
        let (dirty_ids, painter_dirty_ids, dev_dirty_ids, encirclement_cleared) = {
            let board = self.board.read();
            let dirty_ids = board.take_dirty_chunks();
            let painter_dirty_ids = board.take_painter_dirty_chunks();
            let dev_dirty_ids = board.take_development_dirty_chunks();
            let encirclement_cleared = board.take_encirclement_cleared_cells();
            (dirty_ids, painter_dirty_ids, dev_dirty_ids, encirclement_cleared)
        };
        let pending_recolor_logs: Vec<crate::state::PendingRecolorLog> = {
            let mut store = self.pending_recolor_logs.lock();
            std::mem::take(&mut *store)
                .into_iter()
                .filter(|log| log.season_id == season_id && log.map_generation == current_map_gen)
                .collect()
        };
        if dirty_ids.is_empty()
            && painter_dirty_ids.is_empty()
            && dev_dirty_ids.is_empty()
            && encirclement_cleared.is_empty()
            && pending_recolor_logs.is_empty()
        {
            return Ok(0);
        }
        let mut guard = DirtyRestoreGuard {
            board: &self.board,
            pending_recolor_logs_store: &self.pending_recolor_logs,
            dirty_ids,
            painter_dirty_ids,
            dev_dirty_ids,
            encirclement_cleared: encirclement_cleared.clone(),
            pending_recolor_logs,
            armed: true,
        };
        // 待機中のキャンセルでも復元できるようガードは呼び出し側で保持する。
        let board = Arc::clone(&self.board);
        let dirty_ids = guard.dirty_ids.clone();
        let painter_dirty_ids = guard.painter_dirty_ids.clone();
        let dev_dirty_ids = guard.dev_dirty_ids.clone();
        let (payloads, painter_payloads, dev_payloads) = tokio::task::spawn_blocking(move || {
            let board = board.read();
            let payloads: Vec<(usize, Vec<u8>)> = dirty_ids
                .iter()
                .map(|&cid| (cid, board.extract_chunk_bytes(cid)))
                .collect();
            let painter_payloads: Vec<(usize, Vec<u8>)> = painter_dirty_ids
                .iter()
                .map(|&cid| (cid, board.extract_painter_chunk_bytes(cid)))
                .collect();
            let dev_payloads: Vec<(usize, Vec<u8>)> = dev_dirty_ids
                .iter()
                .map(|&cid| (cid, board.extract_development_chunk_bytes(cid)))
                .collect();
            (payloads, painter_payloads, dev_payloads)
        }).await.map_err(|e| sqlx::Error::Protocol(format!("保存チャンク抽出失敗: {e}")))?;
        let count = payloads.len()
            + painter_payloads.len()
            + dev_payloads.len()
            + usize::from(!encirclement_cleared.is_empty())
            + guard.pending_recolor_logs.len();
        let mut tx = begin_immediate(&self.pool).await?;
        crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads).await?;
        crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &painter_payloads).await?;
        crate::db::save_development_chunks_in_tx(&mut tx, season_id, &dev_payloads).await?;
        crate::db::delete_encirclement_cells_in_tx(&mut tx, season_id, &encirclement_cleared).await?;
        Self::save_recolor_logs_in_tx(&mut tx, &guard.pending_recolor_logs).await?;
        tx.commit().await?;
        guard.armed = false;
        Ok(count)
    }

    /// 新シーズンへの自動遷移チェック（終了後に到来する次の準備開始時刻 JST に新マップ生成・リセット）
    pub async fn check_season_rollover(&self) -> Result<bool, String> {
        self.check_season_rollover_with_clock(Utc::now).await
    }

    pub(crate) async fn check_season_rollover_with_clock(
        &self,
        clock: impl Fn() -> chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        // 毎秒の不要なロック取得を避けるため高速事前チェックを行う
        // 手動フェーズ固定中は max_ticks 自動凍結済みであっても結果発表を維持し、自動ロールオーバーを抑止する
        if self.phase_override.read().is_some() {
            return Ok(false);
        }
        let current_cycle_pre = self.current_cycle_id();
        let schedule_pre = self.current_schedule();
        let required_cycle_pre = current_cycle_pre + 1;
        if compute_cycle_id(clock(), schedule_pre) < required_cycle_pre {
            return Ok(false);
        }

        let action_guard = self.action_mutex.lock().await;
        if self.phase_override.read().is_some() {
            return Ok(false);
        }
        let current = self.current_season_id();
        let current_cycle = self.current_cycle_id();
        let schedule = self.current_schedule();
        let required_cycle = current_cycle + 1;
        let target_cycle = compute_cycle_id(clock(), schedule);
        if target_cycle < required_cycle {
            return Ok(false);
        }
        let old_rules = self.current_game_rules();
        let next_rules = old_rules.for_cycle(current_cycle, target_cycle);
        let target_season = current.saturating_add(1 + (target_cycle - required_cycle));

        if let Err(e) = self.flush_dirty_chunks_locked().await {
            tracing::error!("シーズン切替前のダーティチャンク保存失敗: {}", e);
            return Err(format!("シーズン切替前のダーティチャンク保存失敗: {}", e));
        }
        let (existing, new_params) =
            match load_existing_board_only(&self.pool, target_season).await? {
                Some((b, p)) => (Some(b), p),
                None => {
                    let seed = self
                        .config
                        .map_seed
                        .map(|base| derive_season_seed(base, target_season))
                        .unwrap_or_else(|| rand::thread_rng().gen_range(1..=(1u64 << 50)));
                    let prev_params = self.current_map_params();
                    let p = if prev_params.validate().is_ok() {
                        prev_params.with_seed(seed)
                    } else {
                        MapGenParams::default_with_seed(seed)
                    };
                    (None, p)
                }
            };
        let (new_board, chunks, tl_raw_bytes) = prepare_map(new_params, existing).await?;
        let (tl_raw_arc, tl_initial_gz) =
            super::tick_exec::compress_initial_timelapse_frame(tl_raw_bytes).await?;
        let tl_board_width = new_board.width;
        let tl_board_height = new_board.height;

        // タイムラプス削除と他タスクの遅延保存・認証TXを直列化するため
        // action_mutex -> season_lifecycle_lock.write -> timelapse_write_lock -> begin_immediate の順で取得する
        let lifecycle_guard = self.season_lifecycle_lock.write().await;
        let mut tl_guard = self.timelapse_write_lock.lock().await;
        // 旧シーズンの未確定撮影をアーカイブ前に順序どおり確定する。一時失敗時は切替を中断し旧データを消さない。
        // 起動時復旧待ち中は通常撮影と同じ判定を使い、同一盤面の旧プロセス未確定撮影を誤削除しない。
        debug_assert_eq!(current, self.current_season_id());
        self.drain_pending_timelapse_captures_locked(&mut tl_guard, false)
            .await
            .map_err(|e| format!("シーズン切替前の未確定タイムラプス確定失敗: {}", e))?;
        // 新規盤面永続化・エンティティ削除・設定初期化・初期フレーム記録を単一 BEGIN IMMEDIATE トランザクションで原子的にコミットする
        let (rollover_now, catchup_min_minute, start_phase, start_boost, initial_frame_id) = {
            let mut tx = begin_immediate(&self.pool)
                .await
                .map_err(|e| format!("新シーズン切替TX開始失敗: {}", e))?;

            if let Some(chunks) = chunks {
                persist_board_chunks_in_tx(&mut tx, target_season, &new_params, &chunks).await?;
            }

            let rollover_now = clock();
            let start_phase =
                compute_phase_jst_for_cycle(rollover_now, target_cycle, schedule);
            let start_boost = self.initial_endgame_boost(start_phase, next_rules.max_ticks);
            let catchup_min_minute = (rollover_now.timestamp() / 60) + 1;
            let recovered_prev_logs =
                crate::ws::recover_pending_batch_logs_in_tx(&mut tx, current).await?;
            crate::db::archive_timelapse_in_tx(&mut tx, current, current_cycle, old_rules)
                .await.map_err(|e| format!("タイムラプスのアーカイブ失敗: {}", e))?;
            if next_rules != old_rules {
                crate::db::save_game_rules_tx(&mut tx, &next_rules).await?;
            }
            finalize_season_rollover_in_tx(
                &mut tx,
                target_season,
                target_cycle,
                start_phase,
                start_boost,
                rollover_now,
                catchup_min_minute,
            )
                .await?;
            let initial_frame_id = super::tick_exec::insert_initial_timelapse_frame_in_tx(
                &mut tx,
                target_season,
                tl_board_width,
                tl_board_height,
                &tl_raw_arc,
                &tl_initial_gz,
                next_rules.max_layers,
                next_rules.assimilation_required_ticks,
            )
            .await?;

            tx.commit()
                .await
                .map_err(|e| format!("新シーズン切替TXコミット失敗: {}", e))?;
            if recovered_prev_logs > 0 {
                tracing::info!(
                    "シーズン切替前に前シーズン ({}) の未公開一括塗りログ {} 件を確定公開しました",
                    current, recovered_prev_logs
                );
            }
            (rollover_now, catchup_min_minute, start_phase, start_boost, initial_frame_id)
        };

        // timelapse_write_lock 保持中に map_generation を進め、確定済み初期フレームを直前状態へ登録して
        // 旧シーズンの遅延保存破棄と後続撮影の順序を保証する
        let presence = self.ws_presence_lock.write();
        let expected_gen = self.publish_new_board(new_board, new_params, target_season);
        self.startup_timelapse_recovery_pending
            .store(false, Ordering::Release);
        self.record_committed_initial_timelapse_state(
            &mut tl_guard,
            target_season,
            expected_gen,
            tl_board_width,
            tl_board_height,
            initial_frame_id,
            tl_raw_arc,
        );
        drop(tl_guard);

        self.clear_all_season_cooldowns();
        drop(presence);
        self.clear_snapshot_cache();
        // シーズン移行時は旧録画の保持対象も変わる。
        self.invalidate_timelapse_frames(None);
        self.invalidate_factions_cache();

        *self.game_rules.write() = next_rules;
        self.season_cycle_id.store(target_cycle, Ordering::Release);
        *self.phase_override.write() = None;
        self.prep_auto_start_at.store(0, Ordering::Release);
        *self.manual_tick_offset.write() = 0;
        self.point_settlement_elapsed_ticks.store(0, Ordering::Release);
        *self.map_regenerated_at.write() = Some(rollover_now);
        *self.tick_catchup_min_minute.write() = Some(catchup_min_minute);
        self.auto_frozen_season_id.store(0, Ordering::Release);
        self.endgame_boost_active.store(start_boost, Ordering::Release);
        self.tick_schedule_reset_gen.fetch_add(1, Ordering::AcqRel);

        self.broadcast_board_reset("season_reset", rollover_now, start_phase);

        drop(lifecycle_guard);
        drop(action_guard);

        Ok(true)
    }
}

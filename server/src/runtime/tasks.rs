use super::lifecycle::wait_for_shutdown_watch;
use super::startup::{
    resolve_initial_last_auto_backup_state, InitialAutoBackupState, StartupContext,
};
use crate::db;
use crate::push;
use crate::season::{self, SeasonPhase, SeasonSchedule};
use crate::ws;
use chrono::{Timelike, Utc};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

/// サーバー常駐バックグラウンドタスク群のハンドル
pub struct BackgroundTasks {
    pub task1: JoinHandle<()>,
    pub task2: JoinHandle<()>,
    pub task3: JoinHandle<()>,
    pub task4: JoinHandle<()>,
    pub task5: JoinHandle<()>,
    pub task6: JoinHandle<()>,
}

/// 6 種のバックグラウンドタスクを起動してハンドルを返す
pub fn spawn_all(ctx: &StartupContext) -> BackgroundTasks {
    let state = &ctx.state;
    BackgroundTasks {
        task1: tokio::spawn(flush_board(Arc::clone(state), state.subscribe_shutdown())),
        task2: tokio::spawn(watch_ticks(Arc::clone(state), state.subscribe_shutdown(), ctx.is_resumed_existing_season, ctx.init_last_tick_hour, ctx.init_last_tick_minute)),
        task3: tokio::spawn(maintain_database(Arc::clone(state), state.subscribe_shutdown(), ctx.checkpoint.clone())),
        task4: if state.push_disabled.load(Ordering::Acquire) {
            let mut rx = state.subscribe_shutdown();
            let _unused_rx = state.take_push_receiver();
            tokio::spawn(async move {
                wait_for_shutdown_watch(&mut rx).await;
            })
        } else {
            tokio::spawn(push::run_push_worker(
                state.pool.clone(),
                state.vapid_keys.read().clone().expect("VAPID keys initialized"),
                state.config.push_allowed_hosts.clone(),
                Arc::clone(&state.web_push_sent_count),
                Arc::clone(&state.web_push_failed_count),
                state.take_push_receiver().expect("push_rx exists once"),
                state.subscribe_shutdown(),
            ))
        },
        task5: tokio::spawn(ws::run_online_users_broadcaster(Arc::clone(state), Duration::from_secs(2))),
        task6: tokio::spawn(backup_database(Arc::clone(state), state.subscribe_shutdown())),
    }
}

/// 5秒ごとにダーティチャンクのみ SQLite へ非同期バッチ保存
async fn flush_board(
    st: Arc<crate::state::AppState>,
    mut rx: tokio::sync::watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            res = rx.changed() => {
                if res.is_err() || *rx.borrow() {
                    break;
                }
            }
        }
        if *rx.borrow() {
            break;
        }
        match st.flush_dirty_chunks().await {
            Ok(n) if n > 0 => info!("ダーティチャンク保存完了: {} チャンク", n),
            Err(e) => error!("ダーティチャンク保存エラー: {}", e),
            _ => {}
        }
        if let Err(e) = st.flush_pending_last_disconnected().await {
            error!("最終切断時刻保存エラー: {}", e);
        }
        if let Err(e) = st.flush_pending_client_meta().await {
            error!("クライアント接続情報保存エラー: {}", e);
        }
        if let Err(e) = st.flush_access_stats().await {
            error!("アクセス統計保存エラー: {}", e);
        }
    }
}

/// 定期ティック監視ループの候補選定・境界追跡状態（テストからも同一ロジックを検証可能にする）
pub(super) struct TickWatchState {
    pub(super) last_tick_hour: Option<(i64, u32)>,
    pub(super) last_tick_minute: Option<i64>,
    pub(super) boundary_tracker: TickBoundaryTracker,
    /// 新規シーズン起動・ロールオーバー直後の同分内遡及補完を抑止するための境界（日程変更の遅延検知では進めない）
    season_min_catchup: Option<i64>,
    prev_schedule_fingerprint: Option<SeasonSchedule>,
    last_schedule_reset_gen: u64,
    last_committed_phase_gen: u64,
}

impl TickWatchState {
    fn seed_boundary_tracker_from_persisted_phase(
        tracker: &mut TickBoundaryTracker,
        st: &crate::state::AppState,
    ) {
        let cur_sid = st.current_season_id();
        let is_auto_schedule = st.phase_override.read().is_none()
            && st.auto_frozen_season_id.load(Ordering::Acquire) != cur_sid;
        if let Some((sid, persisted_phase)) = *st.last_synced_phase.lock() {
            if sid == cur_sid && persisted_phase == SeasonPhase::Active && is_auto_schedule {
                tracker.commit_phase(persisted_phase, true);
            }
        }
    }

    pub(super) fn new(
        st: &crate::state::AppState,
        is_resumed_existing_season: bool,
        init_last_tick_hour: Option<(i64, u32)>,
        init_last_tick_minute: Option<i64>,
        now: chrono::DateTime<Utc>,
    ) -> Self {
        let mut boundary_tracker = TickBoundaryTracker::new(is_resumed_existing_season);
        // 既存DB再開時も含めて保存済みの自動開催フェーズを境界追跡へ引き継ぎ、
        // 初回周回の途中で自然終了をまたいでも終了枠を消化するまで凍結確定を保留する。
        Self::seed_boundary_tracker_from_persisted_phase(&mut boundary_tracker, st);
        Self {
            last_tick_hour: init_last_tick_hour,
            last_tick_minute: init_last_tick_minute,
            boundary_tracker,
            season_min_catchup: if is_resumed_existing_season
                || st.tick_catchup_min_minute.read().is_some()
            {
                None
            } else {
                Some(next_minute_after(now))
            },
            prev_schedule_fingerprint: None,
            last_schedule_reset_gen: st.tick_schedule_reset_gen.load(Ordering::Acquire),
            last_committed_phase_gen: st.committed_phase_transition.lock().0,
        }
    }

    pub(super) fn on_season_rollover(
        &mut self,
        st: &crate::state::AppState,
        now: chrono::DateTime<Utc>,
    ) {
        self.boundary_tracker.on_season_rollover();
        Self::seed_boundary_tracker_from_persisted_phase(&mut self.boundary_tracker, st);
        self.season_min_catchup = if st.tick_catchup_min_minute.read().is_some() {
            None
        } else {
            Some(next_minute_after(now))
        };
        self.last_tick_hour = None;
        self.last_tick_minute = None;
        self.last_schedule_reset_gen = st.tick_schedule_reset_gen.load(Ordering::Acquire);
        self.last_committed_phase_gen = st.committed_phase_transition.lock().0;
    }

    /// 新規シーズン・永続化済み補完禁止境界・マップ再生成境界の最大値を返す（監視側の遅延検知時刻は混ぜない）
    pub(super) fn effective_min_catchup(&self, st: &crate::state::AppState) -> Option<i64> {
        let mut min_mk = self.season_min_catchup;
        if let Some(persisted) = *st.tick_catchup_min_minute.read() {
            min_mk = Some(min_mk.map_or(persisted, |cur| cur.max(persisted)));
        }
        if let Some(reset) = *st.map_regenerated_at.read() {
            let reset_min = (reset.timestamp() / 60) + 1;
            min_mk = Some(min_mk.map_or(reset_min, |cur| cur.max(reset_min)));
        }
        min_mk
    }

    /// 管理操作や自動開幕で確定したフェーズを、次の境界判定に反映する。
    fn refresh_committed_phase(&mut self, st: &crate::state::AppState, season_id: i64) {
        let (generation, committed) = *st.committed_phase_transition.lock();
        if generation == self.last_committed_phase_gen {
            return;
        }
        self.last_committed_phase_gen = generation;
        if let Some((sid, phase, is_auto)) = committed {
            if sid == season_id {
                self.boundary_tracker.commit_phase(phase, is_auto);
            }
        }
    }

    /// 現在時刻 `now` における実行候補ティック `(slot_dt, slot_mk, hour_key, is_frozen_boundary)` と `tick_interval` を選定する
    pub(super) async fn select_tick_candidate(
        &mut self,
        st: &crate::state::AppState,
        now: chrono::DateTime<Utc>,
    ) -> (Option<(chrono::DateTime<Utc>, i64, Option<(i64, u32)>, bool)>, u32) {
        let rules_cfg = st.current_game_rules();
        let schedule = SeasonSchedule::from_rules(rules_cfg);
        let schedule_fp = schedule;
        let tick_interval = rules_cfg.tick_interval_minutes.max(1);
        let cur_reset_gen = st.tick_schedule_reset_gen.load(Ordering::Acquire);
        if cur_reset_gen != self.last_schedule_reset_gen
            || self
                .prev_schedule_fingerprint
                .is_some_and(|prev| prev != schedule_fp)
        {
            self.last_schedule_reset_gen = cur_reset_gen;
            self.last_tick_hour = None;
            sync_minute_setting(&st.pool, "last_tick_minute", &mut self.last_tick_minute).await;
            // 日程変更・フェーズ復帰時の補完禁止境界は変更確定TXで永続化済みの tick_catchup_min_minute を使う。
            // ここで監視ループの検知時刻 (now/60 + 1) を加えると、終了1分前の変更を終了分に遅延検知した際に
            // 正当な終了境界Tickを取りこぼすため、検知時刻での後方シフトは行わない。
        }
        self.prev_schedule_fingerprint = Some(schedule_fp);

        let phase = st.phase_at(now);
        let cur_sid = st.current_season_id();
        let is_auto_schedule = st.phase_override.read().is_none()
            && st.auto_frozen_season_id.load(Ordering::Acquire) != cur_sid;
        let cur_cycle_id = st.current_cycle_id();
        let offset = *st.manual_tick_offset.read();
        let end_boundary_slot = if phase == SeasonPhase::Frozen
            && is_auto_schedule
            && !st.has_earlier_custom_limit_before_natural_end(
                rules_cfg,
                None,
                offset,
                cur_cycle_id,
            ) {
            season::current_season_end_boundary_for_cycle(now, cur_cycle_id, schedule)
        } else {
            None
        };
        self.refresh_committed_phase(st, cur_sid);
        let active_boundary_mk = self
            .boundary_tracker
            .prepare_boundary(end_boundary_slot.map(|dt| dt.timestamp() / 60));

        let effective_min_catchup = self.effective_min_catchup(st);
        let tick_candidate = if let (Some(b_dt), Some(b_mk)) =
            (end_boundary_slot, active_boundary_mk)
        {
            if self.boundary_is_due(b_mk, tick_interval, effective_min_catchup) {
                let hour_key = (tick_interval == 60)
                    .then(|| (b_dt.timestamp() / 3600, b_dt.hour()));
                Some((b_dt, b_mk, hour_key, true))
            } else {
                self.boundary_tracker.clear_pending_boundary();
                None
            }
        } else if phase == SeasonPhase::Active {
            let phase_override = *st.phase_override.read();
            let offset = *st.manual_tick_offset.read();
            st.resolve_catchup_active_slot_at(now, rules_cfg, phase_override, offset, cur_cycle_id)
                .and_then(|slot_dt| {
                    let slot_mk = slot_dt.timestamp() / 60;
                    if effective_min_catchup.is_some_and(|min_mk| slot_mk < min_mk)
                        || self.last_tick_minute.is_some_and(|m| m >= slot_mk)
                    {
                        return None;
                    }
                    if tick_interval == 60 {
                        let slot_bucket = slot_dt.timestamp() / 3600;
                        if self.last_tick_hour.is_some_and(|(b, _)| b >= slot_bucket) {
                            return None;
                        }
                        Some((slot_dt, slot_mk, Some((slot_bucket, slot_dt.hour())), false))
                    } else {
                        Some((slot_dt, slot_mk, None, false))
                    }
                })
        } else {
            None
        };
        (tick_candidate, tick_interval)
    }

    pub(super) async fn record_tick_succeeded(
        &mut self,
        st: &crate::state::AppState,
        slot_mk: i64,
        tick_hour_key: Option<(i64, u32)>,
    ) {
        self.boundary_tracker.clear_pending_boundary();
        if !sync_minute_setting(&st.pool, "last_tick_minute", &mut self.last_tick_minute).await {
            self.last_tick_minute = Some(slot_mk);
        }
        if !sync_hour_setting(&st.pool, "last_tick_hour", &mut self.last_tick_hour).await {
            if let Some(hk) = tick_hour_key {
                self.last_tick_hour = Some(hk);
            }
        }
    }

    /// 補完不能になったカスタム上限到達済み・未凍結を、盤面処理を走らせず凍結確定する
    #[cfg(test)]
    pub(super) async fn finalize_expired_custom_limit_if_needed(
        &mut self,
        st: &crate::state::AppState,
        now: chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        self.finalize_expired_custom_limit_if_needed_with_clock(st, || now)
            .await
    }

    /// 補完不能になったカスタム上限到達済み・未凍結を、排他取得後の時刻で再判定して盤面処理なしで凍結確定する
    pub(super) async fn finalize_expired_custom_limit_if_needed_with_clock(
        &mut self,
        st: &crate::state::AppState,
        clock: impl Fn() -> chrono::DateTime<Utc>,
    ) -> Result<bool, String> {
        let finalized = st
            .finalize_expired_custom_limit_auto_freeze_with_clock(self.season_min_catchup, clock)
            .await?;
        if finalized {
            self.boundary_tracker.clear_pending_boundary();
            self.boundary_tracker
                .commit_phase(SeasonPhase::Frozen, false);
        }
        Ok(finalized)
    }

    /// 候補選定後に自然終了をまたぎ、まだ未選定・未実行の自然終了境界Tickが残っているかを判定する。
    /// true の場合はこの周回で Frozen の同期・commit_phase を行わず、Active の追跡状態を次周回へ引き継ぐ。
    pub(super) fn has_unselected_natural_end_boundary(
        &mut self,
        st: &crate::state::AppState,
        phase_now: chrono::DateTime<Utc>,
    ) -> bool {
        let cur_sid = st.current_season_id();
        if st.phase_at(phase_now) != SeasonPhase::Frozen
            || st.phase_override.read().is_some()
            || st.auto_frozen_season_id.load(Ordering::Acquire) == cur_sid
        {
            return false;
        }
        // 候補選定後に再生成などで開催へ戻った場合も、終了枠より先に凍結を同期しない。
        self.refresh_committed_phase(st, cur_sid);
        if self.boundary_tracker.prev_phase != Some(SeasonPhase::Active)
            || !self.boundary_tracker.prev_is_auto_schedule
        {
            return false;
        }
        let rules_cfg = st.current_game_rules();
        let schedule = SeasonSchedule::from_rules(rules_cfg);
        let cur_cycle_id = st.current_cycle_id();
        let offset = *st.manual_tick_offset.read();
        if st.has_earlier_custom_limit_before_natural_end(
            rules_cfg,
            None,
            offset,
            cur_cycle_id,
        ) {
            return false;
        }
        let Some(b_dt) =
            season::current_season_end_boundary_for_cycle(phase_now, cur_cycle_id, schedule)
        else {
            return false;
        };
        self.boundary_is_due(
            b_dt.timestamp() / 60,
            rules_cfg.tick_interval_minutes.max(1),
            self.effective_min_catchup(st),
        )
    }

    // 直前の通常Tickが成功しても、終了枠自体の実行済みキーが進むまでは凍結を保留する。
    fn boundary_is_due(&self, minute: i64, interval: u32, min_catchup: Option<i64>) -> bool {
        min_catchup.is_none_or(|min| minute >= min)
            && self.last_tick_minute.is_none_or(|last| last < minute)
            && (interval != 60 || self.last_tick_hour.is_none_or(|(hour, _)| hour < minute / 60))
    }
}

/// 毎時00分00秒ターンティック実行 & シーズン遷移監視
async fn watch_ticks(
    st: Arc<crate::state::AppState>,
    mut rx: tokio::sync::watch::Receiver<bool>,
    is_resumed_existing_season: bool,
    init_last_tick_hour: Option<(i64, u32)>,
    init_last_tick_minute: Option<i64>,
) {
    const MAX_RETRY_PER_CYCLE: u32 = 3;
    let mut interval = tokio::time::interval(Duration::from_secs(1));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut watch_state = TickWatchState::new(
        &st,
        is_resumed_existing_season,
        init_last_tick_hour,
        init_last_tick_minute,
        Utc::now(),
    );
    let mut rollover_backoff: Option<(u32, tokio::time::Instant)> = None;
    let mut prep_release_backoff: Option<(u32, tokio::time::Instant)> = None;
    let mut tick_backoff: Option<(i64, u32, tokio::time::Instant)> = None;
    let mut phase_sync_backoff: Option<(i64, SeasonPhase, u32, tokio::time::Instant)> =
        None;

    loop {
        tokio::select! {
            _ = interval.tick() => {}
            res = rx.changed() => {
                if res.is_err() || *rx.borrow() {
                    break;
                }
            }
        }
        if *rx.borrow() {
            break;
        }

        // 新シーズン遷移チェック（準備開始時）を先に実行し、完了後の現在時刻でフェーズ・ティックを評価する
        let rollover_blocked = rollover_backoff
            .is_some_and(|(_, until)| tokio::time::Instant::now() < until);
        if !rollover_blocked {
            match st.check_season_rollover().await {
                Ok(rolled_over) => {
                    rollover_backoff = None;
                    if rolled_over {
                        // シーズン切替直後に旧シーズンの境界・バックオフ・補完対象を持ち越さないよう初期化する
                        watch_state.on_season_rollover(&st, Utc::now());
                        prep_release_backoff = None;
                        tick_backoff = None;
                        phase_sync_backoff = None;
                    }
                }
                Err(e) => {
                    error!("シーズン遷移エラー: {}", e);
                    let fails = rollover_backoff.map_or(1, |(f, _)| f.saturating_add(1));
                    let delay =
                        Duration::from_secs(2u64.saturating_pow(fails.min(5)).min(60));
                    rollover_backoff =
                        Some((fails, tokio::time::Instant::now() + delay));
                }
            }
        }
        let now = Utc::now();

        // 手動「準備フェーズ」固定中に指定開幕時刻へ到達した場合は、自動判定へ戻して開幕させる
        let prep_release_blocked = prep_release_backoff
            .is_some_and(|(_, until)| tokio::time::Instant::now() < until);
        if !prep_release_blocked {
            match st.release_preparation_override_if_due_with_clock(Utc::now).await {
                Ok(true) => {
                    info!("準備フェーズの自動開幕によりフェーズ上書きを解除しました");
                    prep_release_backoff = None;
                }
                Ok(false) => {
                    prep_release_backoff = None;
                }
                Err(e) => {
                    error!("準備フェーズ自動開幕エラー: {}", e);
                    let fails =
                        prep_release_backoff.map_or(1, |(f, _)| f.saturating_add(1));
                    let delay =
                        Duration::from_secs(2u64.saturating_pow(fails.min(5)).min(60));
                    prep_release_backoff =
                        Some((fails, tokio::time::Instant::now() + delay));
                }
            }
        }

        let (tick_candidate, tick_interval) = watch_state.select_tick_candidate(&st, now).await;

        let mut tick_executed = false;
        if let Some((slot_dt, slot_mk, tick_hour_key, is_frozen_boundary)) = tick_candidate {
            let tick_blocked = match tick_backoff {
                Some((k, _, until)) if k == slot_mk => tokio::time::Instant::now() < until,
                _ => false,
            };
            if !tick_blocked {
                match st
                    .execute_scheduled_tick_for_slot_with_clock(
                        is_frozen_boundary,
                        slot_mk,
                        tick_hour_key,
                        slot_dt,
                        Utc::now,
                    )
                    .await
                {
                    Ok(Some(summary)) => {
                        tick_executed = true;
                        info!(
                            "ティック完了 (間隔={}分, 境界={}): {:?}",
                            tick_interval, is_frozen_boundary, summary
                        );
                        tick_backoff = None;
                        watch_state
                            .record_tick_succeeded(&st, slot_mk, tick_hour_key)
                            .await;
                    }
                    Ok(None) => {
                        // action_mutex 取得後の再検証で非Activeまたは既実行だった場合は DB の既実行キーを同期して空回りを防ぐ
                        watch_state.boundary_tracker.clear_pending_boundary();
                        let min_ok = sync_minute_setting(
                            &st.pool,
                            "last_tick_minute",
                            &mut watch_state.last_tick_minute,
                        )
                        .await;
                        let hour_ok = sync_hour_setting(
                            &st.pool,
                            "last_tick_hour",
                            &mut watch_state.last_tick_hour,
                        )
                        .await;
                        if min_ok && hour_ok {
                            tick_backoff = None;
                        } else {
                            let fails = match tick_backoff {
                                Some((k, f, _)) if k == slot_mk => f.saturating_add(1),
                                _ => 1,
                            };
                            let delay = Duration::from_secs(
                                2u64.saturating_pow(fails.min(6)).min(60),
                            );
                            tick_backoff = Some((
                                slot_mk,
                                fails,
                                tokio::time::Instant::now() + delay,
                            ));
                        }
                    }
                    Err(e) => {
                        if e.contains("開催フェーズではないため") {
                            warn!("定期ティックスキップ: {}", e);
                            tick_backoff = None;
                            watch_state.boundary_tracker.clear_pending_boundary();
                        } else {
                            error!("定期ティックエラー: {}", e);
                            let fails = match tick_backoff {
                                Some((k, f, _)) if k == slot_mk => f.saturating_add(1),
                                _ => 1,
                            };
                            let delay = Duration::from_secs(
                                2u64.saturating_pow(fails.min(6)).min(60),
                            );
                            tick_backoff = Some((
                                slot_mk,
                                fails,
                                tokio::time::Instant::now() + delay,
                            ));
                        }
                    }
                }
            }
        }

        if !tick_executed {
            match watch_state
                .finalize_expired_custom_limit_if_needed_with_clock(&st, Utc::now)
                .await
            {
                Ok(true) => {
                    tick_backoff = None;
                    info!("カスタム上限の最終Tick補完猶予超過により自動凍結を確定しました");
                }
                Ok(false) => {}
                Err(e) => {
                    error!("カスタム上限の補完猶予超過自動凍結エラー: {}", e);
                }
            }
        }

        let phase_now = Utc::now();
        let next_phase = st.phase_at(phase_now);
        // 開催終了境界ティックが一時失敗してリトライ待機中の間、または候補選定後に自然終了をまたいで
        // 未実行の終了境界ティックが残っている間は、Frozen 同期・commit_phase を行わず次周回へ引き継ぐ
        let waiting_boundary_retry =
            watch_state.boundary_tracker.is_waiting_boundary_retry(tick_backoff);
        let defer_for_natural_end_boundary = watch_state
            .has_unselected_natural_end_boundary(&st, phase_now);
        if !waiting_boundary_retry && !defer_for_natural_end_boundary {
            // 開幕や自然凍結など未永続化のフェーズ遷移は、通常Tickと同周回やフォールバック通知後も含めて action_mutex 下で永続化を再試行する
            let cur_sid = st.current_season_id();
            let need_phase_sync = (watch_state.boundary_tracker.prev_phase.is_some()
                || st.last_synced_phase.lock().is_some())
                && !st.is_phase_already_synced(cur_sid, next_phase);
            let mut delay_phase_commit = false;
            if need_phase_sync {
                let blocked = match phase_sync_backoff {
                    Some((bsid, bphase, _, until))
                        if bsid == cur_sid && bphase == next_phase =>
                    {
                        tokio::time::Instant::now() < until
                    }
                    _ => false,
                };
                if blocked {
                    delay_phase_commit = !st.is_phase_already_broadcast(cur_sid, next_phase);
                } else if st.sync_phase_transition_if_needed(phase_now).await
                    || st.is_phase_already_synced(cur_sid, next_phase)
                {
                    phase_sync_backoff = None;
                } else {
                    let fails = match phase_sync_backoff {
                        Some((bsid, bphase, f, _))
                            if bsid == cur_sid && bphase == next_phase =>
                        {
                            f.saturating_add(1)
                        }
                        _ => 1,
                    };
                    if fails >= MAX_RETRY_PER_CYCLE {
                        st.force_broadcast_phase_sync_if_needed(phase_now).await;
                        // 通知だけ先行させても永続化済みにはせず、DB復旧後にログ・設定を再試行できるようバックオフ付きで継続する
                        phase_sync_backoff = Some((
                            cur_sid,
                            next_phase,
                            fails,
                            tokio::time::Instant::now() + Duration::from_secs(60),
                        ));
                    } else {
                        let delay =
                            Duration::from_secs(2u64.saturating_pow(fails.min(5)).min(60));
                        phase_sync_backoff = Some((
                            cur_sid,
                            next_phase,
                            fails,
                            tokio::time::Instant::now() + delay,
                        ));
                        delay_phase_commit = true;
                    }
                }
            } else {
                phase_sync_backoff = None;
            }
            if !delay_phase_commit {
                let next_is_auto_schedule = st.phase_override.read().is_none()
                    && st.auto_frozen_season_id.load(Ordering::Acquire)
                        != st.current_season_id();
                watch_state
                    .boundary_tracker
                    .commit_phase(next_phase, next_is_auto_schedule);
            }
        }
    }
}

/// 定期掃除で未補充の枠を満タンに戻さないよう、上限到達時の掃除と同じ保持時間を使う。
fn action_limiter_idle(rules: &crate::board::GameRulesConfig) -> (Duration, Duration) {
    use crate::auth::RateLimiter;

    let paint = RateLimiter::cleanup_idle_duration(
        rules.paint_burst.into(),
        rules.paint_max_per_sec.into(),
    );
    let recolor = RateLimiter::cleanup_idle_duration(
        rules.recolor_burst.into(),
        rules.recolor_max_per_sec.into(),
    );
    (paint, recolor)
}

#[test]
fn periodic_action_cleanup_waits_for_refill_of_each_mode() {
    use crate::board::{GameRulesConfig, MAX_ACTION_RATE_LIMIT};

    let mut rules = GameRulesConfig {
        paint_burst: MAX_ACTION_RATE_LIMIT,
        paint_max_per_sec: 1,
        recolor_burst: 1,
        recolor_max_per_sec: 1,
        ..Default::default()
    };
    let slow = Duration::from_secs(u64::from(MAX_ACTION_RATE_LIMIT).max(120));
    let normal = Duration::from_secs(120);
    assert_eq!(action_limiter_idle(&rules), (slow, normal));
    std::mem::swap(&mut rules.paint_burst, &mut rules.recolor_burst);
    assert_eq!(action_limiter_idle(&rules), (normal, slow));
}

/// 15秒ごとの軽量 WAL チェックポイント＋60秒ごとのレートリミット・セッション・古いデータ掃除
async fn maintain_database(
    st: Arc<crate::state::AppState>,
    mut rx: tokio::sync::watch::Receiver<bool>,
    checkpoint: Arc<tokio::sync::Notify>,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 起動直後の即時発火を消費し、初回実行を15秒後に揃える
    interval.tick().await;
    let mut sub_tick_counter = 0u32;
    // 初回クリーンアップを起動60秒後に実行し、以降は10分（60秒×10回）間隔で実行する
    let mut old_data_cleanup_counter = 9u32;
    loop {
        tokio::select! {
            _ = checkpoint.notified() => {
                if *rx.borrow() {
                    break;
                }
                db::checkpoint_wal_periodic_ex(&st.pool, false).await;
                continue;
            }
            _ = interval.tick() => {}
            res = rx.changed() => {
                if res.is_err() || *rx.borrow() {
                    break;
                }
            }
        }
        if *rx.borrow() {
            break;
        }
        sub_tick_counter += 1;
        if sub_tick_counter < 4 {
            // 15秒ごとの軽量 PASSIVE チェックポイントで高負荷時の WAL 肥大化を抑える
            db::checkpoint_wal_periodic_ex(&st.pool, false).await;
            continue;
        }
        sub_tick_counter = 0;
        st.ip_limiter.cleanup_stale(Duration::from_secs(120));
        st.account_limiter.cleanup_stale(Duration::from_secs(120));
        let rules = st.current_game_rules();
        let (paint_idle, recolor_idle) = action_limiter_idle(&rules);
        // IP 枠は両モードで共有する。
        st.action_ip_limiter.cleanup_stale(paint_idle.max(recolor_idle));
        st.action_account_limiter.cleanup_stale(paint_idle);
        st.read_limiter.cleanup_stale(Duration::from_secs(120));
        st.public_cell_diag_limiter.cleanup_stale(Duration::from_secs(120));
        st.timelapse_export_limiter.cleanup_stale(Duration::from_secs(300));
        st.log_search_limiter.cleanup_stale(Duration::from_secs(120));
        st.ws_handshake_limiter.cleanup_stale(Duration::from_secs(120));
        let recolor_window = Duration::from_secs(rules.recolor_penalty_window_minutes as u64 * 60);
        st.recolor_limiter.cleanup_stale(recolor_idle, recolor_window);
        st.recolor_global_limiter
            .cleanup_stale(Duration::from_secs(120));
        st.cession_send_limiter.cleanup_stale(Duration::from_secs(120));
        st.cession_eval_limiter.cleanup_stale(Duration::from_secs(120));
        st.alliance_mutation_limiter.cleanup_stale(Duration::from_secs(120));
        st.secede_attempt_limiter.cleanup_stale(Duration::from_secs(120));
        st.ops_limiter.cleanup_stale(Duration::from_secs(120));
        st.metrics_admin_auth_limiter.cleanup_stale(Duration::from_secs(900));
        st.register_limiter.cleanup_stale(Duration::from_secs(900));
        st.register_daily_limiter.cleanup_stale(Duration::from_secs(86_400));
        st.login_limiter.cleanup_stale(Duration::from_secs(900));
        st.login_account_limiter.cleanup_stale(Duration::from_secs(900));
        st.login_username_limiter.cleanup_stale(Duration::from_secs(900));
        st.admin_login_limiter.cleanup_stale(Duration::from_secs(900));
        st.admin_global_login_limiter.cleanup_stale(Duration::from_secs(900));
        st.admin_lockout.cleanup_stale(Duration::from_secs(900));
        st.admin_trusted_ips
            .write()
            .retain(|_, t| t.elapsed() < Duration::from_secs(86_400));
        st.faction_color_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(120));
        st.faction_rename_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::FACTION_RENAME_COOLDOWN_SECS));
        st.ceasefire_reject_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS));
        st.ceasefire_accept_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CEASEFIRE_ACCEPT_COOLDOWN_SECS));
        st.ceasefire_cancel_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS));
        st.campaign_ceasefire_reject_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS));
        st.campaign_join_request_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CAMPAIGN_JOIN_REQUEST_COOLDOWN_SECS));
        st.campaign_ceasefire_cancel_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS));
        st.cession_reject_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CESSION_REJECT_COOLDOWN_SECS));
        st.cession_accept_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CESSION_ACCEPT_COOLDOWN_SECS));
        st.cession_cancel_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::CESSION_CANCEL_COOLDOWN_SECS));
        st.faction_settings_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::FACTION_SETTINGS_COOLDOWN_SECS));
        st.faction_perm_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::FACTION_PERM_COOLDOWN_SECS));
        st.faction_membership_notify_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(crate::state::FACTION_MEMBERSHIP_NOTIFY_COOLDOWN_SECS));
        st.core_attack_alert_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(120));
        st.core_attack_db_notify_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(120));
        st.recolor_log_cooldown
            .retain(|_, t| t.elapsed() < Duration::from_secs(120));
        st.batch_discount_rounding_debt
            .retain(|_, (_, t, _)| t.elapsed() < Duration::from_secs(60));
        let mut expired_tokens = st.cleanup_session_caches();
        expired_tokens.extend(db::cleanup_expired_sessions(&st.pool).await);
        if !expired_tokens.is_empty() {
            st.invalidate_expired_user_sessions(&expired_tokens);
        }
        old_data_cleanup_counter += 1;
        if old_data_cleanup_counter >= 10 {
            old_data_cleanup_counter = 0;
            db::cleanup_old_data_with_shutdown(
                &st.pool,
                st.current_season_id(),
                Some(&rx),
            )
            .await;
        }
        if !*rx.borrow() {
            let backup_guard = st.db_backup_lock.try_lock().ok();
            let allow_escalate = backup_guard.is_some();
            db::checkpoint_wal_periodic_ex(&st.pool, allow_escalate).await;
            drop(backup_guard);
        }
    }
}

const MAX_CONSECUTIVE_UNCONFIRMED_COPIES: u32 = 2;
const BACKUP_RETRY_BASE_SECS: u64 = 900;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PeriodicBackupStepOutcome {
    /// 確定済みバックアップを作成し、基準時刻を更新した（整理失敗のみのケースを含む）
    Confirmed { updated_unix: i64, retry_rotation: bool },
    /// 対処が必要な保存先のためコピー開始前に保留した（未確定コピーを作らない）
    HeldBeforeCopy,
    /// 保護情報確定失敗の連続上限に達したため追加フルコピーを抑止した（復旧後に自動復帰）
    HeldByUnconfirmedLimit,
    /// コピーは作成されたが保護情報未確定のため成功時刻へ含めず短期再照合へ回した
    UnconfirmedExcluded,
    /// コピー作成自体がエラーになった
    Failed,
}

/// 定期自動バックアップの待機・再試行回数・未確定コピー増加抑止を管理する状態機械
#[derive(Debug, Clone)]
pub(super) struct PeriodicBackupScheduler {
    pub(super) last_auto_backup_unix: Option<i64>,
    pub(super) next_backup_retry_at: Option<tokio::time::Instant>,
    pub(super) next_rotation_retry_at: Option<tokio::time::Instant>,
    pub(super) consecutive_unconfirmed_copies: u32,
    pub(super) unconfirmed_pause_baseline_unix: Option<i64>,
    pub(super) backup_interval_i64: i64,
}

impl PeriodicBackupScheduler {
    pub(super) fn from_initial_state(
        state: InitialAutoBackupState,
        backup_interval_secs: u64,
    ) -> Option<Self> {
        let mut scheduler = Self {
            last_auto_backup_unix: None,
            next_backup_retry_at: None,
            next_rotation_retry_at: None,
            consecutive_unconfirmed_copies: 0,
            unconfirmed_pause_baseline_unix: None,
            backup_interval_i64: i64::try_from(backup_interval_secs).unwrap_or(i64::MAX),
        };
        if !scheduler.apply_reconcile_state(state) {
            return None;
        }
        Some(scheduler)
    }

    #[cfg(test)]
    pub(super) fn new(last_auto_backup_unix: Option<i64>, backup_interval_secs: u64) -> Self {
        Self {
            last_auto_backup_unix,
            next_backup_retry_at: None,
            next_rotation_retry_at: None,
            consecutive_unconfirmed_copies: 0,
            unconfirmed_pause_baseline_unix: None,
            backup_interval_i64: i64::try_from(backup_interval_secs).unwrap_or(i64::MAX),
        }
    }

    pub(super) fn is_paused_by_unconfirmed_limit(&self) -> bool {
        self.consecutive_unconfirmed_copies >= MAX_CONSECUTIVE_UNCONFIRMED_COPIES
    }

    /// 短期再照合の結果を反映する（フルコピーは一切作成しない）。
    /// 未確定上限による抑止は、外部保存先で新しい確定済みバックアップを確認した場合のみ解除する。
    /// 停止通知を受け取った場合は `false` を返す。
    pub(super) fn apply_reconcile_state(&mut self, state: InitialAutoBackupState) -> bool {
        match state {
            InitialAutoBackupState::Shutdown => false,
            InitialAutoBackupState::DeferredReconcile => {
                // 外部照合不能時は裏づけのない DB 時刻で先送りや抑止解除をせず短期再照合を継続する
                self.last_auto_backup_unix = None;
                true
            }
            InitialAutoBackupState::UnconfirmedPending {
                last_confirmed_unix,
                unconfirmed_count,
            } => {
                self.consecutive_unconfirmed_copies =
                    self.consecutive_unconfirmed_copies.max(unconfirmed_count);
                if self.is_paused_by_unconfirmed_limit()
                    && self.unconfirmed_pause_baseline_unix.is_none()
                {
                    self.unconfirmed_pause_baseline_unix = Some(last_confirmed_unix);
                    warn!(
                        "保存先に未確定コピーが {} 件残っているため、自動フルコピーの追加を抑止します（原因解消後に管理画面から手動バックアップで確定すると通常運転へ自動復帰します）",
                        self.consecutive_unconfirmed_copies
                    );
                }
                self.last_auto_backup_unix = Some(last_confirmed_unix);
                true
            }
            InitialAutoBackupState::Confirmed {
                last_backup_unix,
                externally_confirmed_unix,
            } => {
                if self.is_paused_by_unconfirmed_limit() {
                    let baseline = self.unconfirmed_pause_baseline_unix.unwrap_or(0);
                    if externally_confirmed_unix.is_some_and(|ext_ts| ext_ts > baseline) {
                        info!(
                            "外部保存先で新しい確定済みバックアップ (unix={}) を確認したため、定期バックアップの未確定抑止を解除して通常運転へ復帰します",
                            externally_confirmed_unix.unwrap_or(last_backup_unix)
                        );
                        self.consecutive_unconfirmed_copies = 0;
                        self.unconfirmed_pause_baseline_unix = None;
                        self.next_backup_retry_at = None;
                    }
                }
                self.last_auto_backup_unix = Some(last_backup_unix);
                true
            }
        }
    }

    /// 今回の定期ティックでフルコピー作成を試行すべきか判定する
    pub(super) fn should_attempt_backup(
        &self,
        now_unix: i64,
        now_instant: tokio::time::Instant,
    ) -> bool {
        let Some(base_unix) = self.last_auto_backup_unix else {
            return false;
        };
        if now_unix.saturating_sub(base_unix) < self.backup_interval_i64 {
            return false;
        }
        if self
            .next_backup_retry_at
            .is_some_and(|until| now_instant < until)
        {
            return false;
        }
        true
    }

    /// 実行完了時点 `finished_at` を基準に待機時間・連続未確定上限・基準時刻を更新する
    pub(super) fn apply_attempt_outcome(
        &mut self,
        outcome: PeriodicBackupStepOutcome,
        finished_at: tokio::time::Instant,
    ) {
        match outcome {
            PeriodicBackupStepOutcome::Confirmed {
                updated_unix,
                retry_rotation,
            } => {
                self.last_auto_backup_unix = Some(updated_unix);
                self.consecutive_unconfirmed_copies = 0;
                self.unconfirmed_pause_baseline_unix = None;
                self.next_rotation_retry_at = if retry_rotation {
                    Some(finished_at + Duration::from_secs(BACKUP_RETRY_BASE_SECS))
                } else {
                    None
                };
                self.next_backup_retry_at = None;
            }
            PeriodicBackupStepOutcome::HeldBeforeCopy
            | PeriodicBackupStepOutcome::HeldByUnconfirmedLimit => {
                // 未確定コピーを成功時刻へ含めず、確認できる保存先へ切り替えた後に短期再照合する
                self.last_auto_backup_unix = None;
                self.next_rotation_retry_at = None;
                self.next_backup_retry_at =
                    Some(finished_at + Duration::from_secs(BACKUP_RETRY_BASE_SECS));
            }
            PeriodicBackupStepOutcome::UnconfirmedExcluded => {
                // 暫定コピーの成功時刻は進めず、連続失敗回数と待機時間を制御して未確定フルコピーの無制限増加を防ぐ
                self.consecutive_unconfirmed_copies =
                    self.consecutive_unconfirmed_copies.saturating_add(1);
                self.next_rotation_retry_at = None;
                if self.is_paused_by_unconfirmed_limit() {
                    self.unconfirmed_pause_baseline_unix = self.last_auto_backup_unix;
                    self.next_backup_retry_at = None;
                    warn!(
                        "保護情報の確定失敗または公開後エラーが {} 回連続したため、未確定フルコピーの自動増加を停止しました（原因解消後に管理画面から手動バックアップで確定すると通常運転へ自動復帰します）",
                        self.consecutive_unconfirmed_copies
                    );
                } else {
                    let wait_secs = BACKUP_RETRY_BASE_SECS.saturating_mul(
                        1u64 << self.consecutive_unconfirmed_copies.saturating_sub(1).min(4),
                    );
                    self.next_backup_retry_at = Some(finished_at + Duration::from_secs(wait_secs));
                }
            }
            PeriodicBackupStepOutcome::Failed => {
                self.next_backup_retry_at =
                    Some(finished_at + Duration::from_secs(BACKUP_RETRY_BASE_SECS));
            }
        }
    }

    /// 定期バックアップ 1 回分を実行し、処理完了時点を基準に待機・連続未確定上限・基準時刻を更新する
    pub(super) async fn execute_scheduled_attempt(
        &mut self,
        st: &crate::state::AppState,
    ) -> PeriodicBackupStepOutcome {
        if self.is_paused_by_unconfirmed_limit() {
            return PeriodicBackupStepOutcome::HeldByUnconfirmedLimit;
        }
        let outcome = run_periodic_backup_attempt(st).await;
        // 待機時間は開始前ではなくコピー・後処理の完了時点から数える
        let finished_at = tokio::time::Instant::now();
        self.apply_attempt_outcome(outcome, finished_at);
        outcome
    }
}

/// 定期自動バックアップの 1 回分の実行判定・作成・基準時刻更新を行う。
/// コピー開始前に保存先の永続化可否を判定し、未確定コピーは確定成功時刻へ含めない。
pub(super) async fn run_periodic_backup_attempt(
    st: &crate::state::AppState,
) -> PeriodicBackupStepOutcome {
    let dir_check = st.config.backup_dir.clone();
    match tokio::task::spawn_blocking(move || {
        db::check_backup_dir_durability_before_auto_backup(&dir_check)
    })
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(reason)) => {
            warn!("定期オンライン DB バックアップを保留しました: {}", reason);
            return PeriodicBackupStepOutcome::HeldBeforeCopy;
        }
        Err(e) => {
            warn!("定期オンライン DB バックアップの保存先確認タスクに失敗しました: {}", e);
            return PeriodicBackupStepOutcome::HeldBeforeCopy;
        }
    }

    match st.create_db_backup_classified().await {
        Ok(outcome) => {
            let can_retry_rotation = outcome.can_retry_rotation();
            let info = outcome.backup;
            match outcome.partial_reason {
                Some(db::BackupPartialReason::ProtectionCommitFailed) => {
                    let rot_warn = outcome.rotation_warning.as_deref().unwrap_or("");
                    warn!(
                        "定期オンライン DB バックアップは作成されましたが保護情報の確定に失敗したため世代整理を中止しました（未確定コピーは成功時刻に含めず、確認できる保存先へ切り替えた後に再照合します）: {} ({} bytes) / {}",
                        info.filename, info.size_bytes, rot_warn
                    );
                    PeriodicBackupStepOutcome::UnconfirmedExcluded
                }
                Some(db::BackupPartialReason::RotationFailed) => {
                    let rot_warn = outcome.rotation_warning.as_deref().unwrap_or("");
                    warn!(
                        "定期オンライン DB バックアップは作成されましたが世代整理に失敗しました（コピーを増やさず世代整理のみ再試行します）: {} ({} bytes) / {}",
                        info.filename, info.size_bytes, rot_warn
                    );
                    let updated_unix = info.modified_unix.max(Utc::now().timestamp());
                    if let Err(e) = db::save_setting(
                        &st.pool,
                        "last_auto_backup_unix",
                        &updated_unix.to_string(),
                    )
                    .await
                    {
                        warn!("last_auto_backup_unix の保存に失敗しました: {}", e);
                    }
                    PeriodicBackupStepOutcome::Confirmed {
                        updated_unix,
                        retry_rotation: can_retry_rotation,
                    }
                }
                None => {
                    info!(
                        "定期オンライン DB バックアップを作成しました: {} ({} bytes)",
                        info.filename, info.size_bytes
                    );
                    let updated_unix = info.modified_unix.max(Utc::now().timestamp());
                    if let Err(e) = db::save_setting(
                        &st.pool,
                        "last_auto_backup_unix",
                        &updated_unix.to_string(),
                    )
                    .await
                    {
                        warn!("last_auto_backup_unix の保存に失敗しました: {}", e);
                    }
                    PeriodicBackupStepOutcome::Confirmed {
                        updated_unix,
                        retry_rotation: false,
                    }
                }
            }
        }
        Err(db::BackupCreateError::PostPublish(e)) => {
            warn!(
                "定期オンライン DB バックアップは最終名への公開後に失敗したため未確定コピーとして計上します（旧世代は削除しません）: {}",
                e
            );
            PeriodicBackupStepOutcome::UnconfirmedExcluded
        }
        Err(db::BackupCreateError::PrePublish(e)) => {
            warn!("定期オンライン DB バックアップに失敗しました: {}", e);
            PeriodicBackupStepOutcome::Failed
        }
    }
}

/// 定期オンライン DB バックアップ（task3 の定期掃除を遅延させないよう独立実行）
async fn backup_database(
    st: Arc<crate::state::AppState>,
    mut rx: tokio::sync::watch::Receiver<bool>,
) {
    let backup_interval_secs = st.config.backup_interval_hours.saturating_mul(3600);
    let backup_enabled =
        backup_interval_secs > 0 && st.config.db_path != std::path::Path::new(":memory:");
    if !backup_enabled {
        wait_for_shutdown_watch(&mut rx).await;
        return;
    }
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval.tick().await;
    let initial_state = resolve_initial_last_auto_backup_state(
        &st.pool,
        &st.config.backup_dir,
        &st.config.db_path,
        st.config.backup_instance_id.as_deref(),
        Duration::from_secs(5),
        Some(&rx),
        Utc::now().timestamp(),
    )
    .await;
    let Some(mut scheduler) =
        PeriodicBackupScheduler::from_initial_state(initial_state, backup_interval_secs)
    else {
        return;
    };
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            res = rx.changed() => {
                if res.is_err() || *rx.borrow() {
                    break;
                }
            }
        }
        if *rx.borrow() {
            break;
        }
        // 初期照合が保留中、または連続未確定上限で抑止中の場合はフルコピーを増やさず短期再照合のみ行う
        if scheduler.last_auto_backup_unix.is_none() || scheduler.is_paused_by_unconfirmed_limit() {
            let state = resolve_initial_last_auto_backup_state(
                &st.pool,
                &st.config.backup_dir,
                &st.config.db_path,
                st.config.backup_instance_id.as_deref(),
                Duration::from_secs(5),
                Some(&rx),
                Utc::now().timestamp(),
            )
            .await;
            if !scheduler.apply_reconcile_state(state) {
                break;
            }
            if scheduler.last_auto_backup_unix.is_none() {
                continue;
            }
        }
        // 前回コピー成功後に世代整理だけ失敗していた場合は、コピーを増やさず世代整理のみ再試行する
        if cfg!(unix) && scheduler
            .next_rotation_retry_at
            .is_some_and(|until| tokio::time::Instant::now() >= until)
        {
            let _backup_guard = st.db_backup_lock.lock().await;
            if *rx.borrow() {
                break;
            }
            match st.retry_db_backup_rotation().await {
                Ok(deleted) => {
                    info!(
                        "保留中だったバックアップ世代整理の再試行に成功しました (削除: {} 件)",
                        deleted
                    );
                    scheduler.next_rotation_retry_at = None;
                }
                Err(e) => {
                    if e.contains("未確定") || e.contains("特定できない") {
                        warn!(
                            "保護情報が未確定のためバックアップ世代整理の再試行を終了します（保存先と保護情報を確認してください）: {}",
                            e
                        );
                        scheduler.next_rotation_retry_at = None;
                    } else {
                        warn!("バックアップ世代整理の再試行に失敗しました: {}", e);
                        scheduler.next_rotation_retry_at = Some(
                            tokio::time::Instant::now() + Duration::from_secs(BACKUP_RETRY_BASE_SECS),
                        );
                    }
                }
            }
        }
        let now_unix = Utc::now().timestamp();
        let now_instant = tokio::time::Instant::now();
        if scheduler.should_attempt_backup(now_unix, now_instant) {
            let _backup_guard = st.db_backup_lock.lock().await;
            if *rx.borrow() {
                break;
            }
            let _ = scheduler.execute_scheduled_attempt(&st).await;
        }
    }
}

/// 指定時刻の次の分（分キー）を返し、切替・起動直後の同分内スロット即暴発を防ぐ
pub(super) fn next_minute_after(now: chrono::DateTime<Utc>) -> i64 {
    (now.timestamp() / 60) + 1
}

/// 非ActiveからActiveへ遷移した直後か判定する（手動・自動を問わず過去スロット遡及補完を抑止）
#[cfg(test)]
pub(super) fn should_suppress_catchup_on_active_transition(
    prev_phase: Option<SeasonPhase>,
    current_phase: SeasonPhase,
) -> bool {
    current_phase == SeasonPhase::Active && prev_phase.is_some_and(|p| p != SeasonPhase::Active)
}


/// 定期ティックループにおける終了境界遷移とロールオーバー後の状態リセットを管理する
pub(super) struct TickBoundaryTracker {
    prev_phase: Option<SeasonPhase>,
    prev_is_auto_schedule: bool,
    allow_startup_boundary_catchup: bool,
    pending_frozen_boundary_key: Option<i64>,
}

impl TickBoundaryTracker {
    pub(super) fn new(is_resumed_existing_season: bool) -> Self {
        Self {
            prev_phase: None,
            prev_is_auto_schedule: false,
            allow_startup_boundary_catchup: is_resumed_existing_season,
            pending_frozen_boundary_key: None,
        }
    }

    /// シーズン切替完了時に前シーズンのフェーズ・境界状態を破棄する
    pub(super) fn on_season_rollover(&mut self) {
        self.prev_phase = None;
        self.prev_is_auto_schedule = false;
        self.allow_startup_boundary_catchup = false;
        self.pending_frozen_boundary_key = None;
    }

    /// 終了境界の分キーを更新し、終了境界ティックを実行すべきならその分キーを返す
    pub(super) fn prepare_boundary(&mut self, boundary_minute_key: Option<i64>) -> Option<i64> {
        let startup_catchup = self.allow_startup_boundary_catchup;
        self.allow_startup_boundary_catchup = false;

        let Some(bmk) = boundary_minute_key else {
            self.pending_frozen_boundary_key = None;
            return None;
        };
        if self
            .pending_frozen_boundary_key
            .is_some_and(|k| k != bmk)
        {
            self.pending_frozen_boundary_key = None;
        }
        if (self.prev_phase == Some(SeasonPhase::Active) && self.prev_is_auto_schedule)
            || (startup_catchup && self.prev_phase.is_none())
        {
            self.pending_frozen_boundary_key = Some(bmk);
        }

        self.pending_frozen_boundary_key.filter(|&k| k == bmk)
    }

    /// 終了境界の保留フラグを明示的に解除する
    pub(super) fn clear_pending_boundary(&mut self) {
        self.pending_frozen_boundary_key = None;
    }

    /// 終了境界ティックが実際にリトライ待機中かどうかを判定する
    pub(super) fn is_waiting_boundary_retry(
        &self,
        tick_backoff: Option<(i64, u32, tokio::time::Instant)>,
    ) -> bool {
        let Some(bmk) = self.pending_frozen_boundary_key else {
            return false;
        };
        matches!(tick_backoff, Some((k, _, _)) if k == bmk)
    }

    /// 次回反復向けに現在フェーズと自動スケジュール状態を確定する
    pub(super) fn commit_phase(&mut self, next_phase: SeasonPhase, next_is_auto_schedule: bool) {
        self.prev_phase = Some(next_phase);
        self.prev_is_auto_schedule = next_is_auto_schedule;
    }
}

/// `last_tick_hour` 文字列 ("bucket:hour") をパースする
pub(crate) fn parse_hour_key(raw: &str) -> Option<(i64, u32)> {
    let (bucket, hour) = raw.trim().split_once(':')?;
    let bucket_val = bucket.parse().ok()?;
    let hour_val = hour.parse::<u32>().ok()?;
    if hour_val >= 24 {
        return None;
    }
    Some((bucket_val, hour_val))
}

/// 分単位の既実行キー文字列をパースする
pub(super) fn parse_minute_key(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok()
}

/// DB から分単位の既実行キーを厳格に読み込み、成功時のみメモリ上の値を更新する
async fn sync_minute_setting(pool: &sqlx::SqlitePool, key: &str, target: &mut Option<i64>) -> bool {
    match db::load_setting_strict(pool, key).await {
        Ok(Some(v)) => match parse_minute_key(&v) {
            Some(mk) => {
                *target = Some(mk);
                true
            }
            None => {
                error!("{} の値が不正なため既存値を維持します: {:?}", key, v);
                false
            }
        },
        Ok(None) => {
            *target = None;
            true
        }
        Err(e) => {
            error!("{} の読み込みに失敗したため既存値を維持します: {}", key, e);
            false
        }
    }
}

/// DB から時間単位の既実行キーを厳格に読み込み、成功時のみメモリ上の値を更新する
async fn sync_hour_setting(
    pool: &sqlx::SqlitePool,
    key: &str,
    target: &mut Option<(i64, u32)>,
) -> bool {
    match db::load_setting_strict(pool, key).await {
        Ok(Some(v)) => match parse_hour_key(&v) {
            Some(hk) => {
                *target = Some(hk);
                true
            }
            None => {
                error!("{} の値が不正なため既存値を維持します: {:?}", key, v);
                false
            }
        },
        Ok(None) => {
            *target = None;
            true
        }
        Err(e) => {
            error!("{} の読み込みに失敗したため既存値を維持します: {}", key, e);
            false
        }
    }
}


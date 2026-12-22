use super::super::startup::*;
use super::super::tasks::*;
use super::temp_bootstrap_config;
use crate::db;
use crate::season::{self, SeasonPhase, SeasonSchedule};
use chrono::Utc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn tick_boundary_tracker_handles_due_skip_retry_rollover_and_startup_catchup() {
    let mut tracker = TickBoundaryTracker::new(false);
    tracker.commit_phase(SeasonPhase::Active, true);

    // 終了境界に入ったが is_tick_due == false でクリアされた場合、waiting_boundary_retry は false になる
    assert_eq!(tracker.prepare_boundary(Some(100)), Some(100));
    tracker.clear_pending_boundary();
    assert!(!tracker.is_waiting_boundary_retry(None));

    // 猶予内は失敗回数によらず同一境界の再試行を待つ。
    let mut tracker2 = TickBoundaryTracker::new(false);
    tracker2.commit_phase(SeasonPhase::Active, true);
    assert_eq!(tracker2.prepare_boundary(Some(200)), Some(200));
    assert!(!tracker2.is_waiting_boundary_retry(None));
    let until = tokio::time::Instant::now() + Duration::from_secs(2);
    assert!(tracker2.is_waiting_boundary_retry(Some((200, 1, until))));
    // 次の分に進んでも同じ終了境界キー(200)であれば保留とリトライ待機を維持する
    assert_eq!(tracker2.prepare_boundary(Some(200)), Some(200));
    assert!(tracker2.is_waiting_boundary_retry(Some((200, 1, until))));
    assert!(tracker2.is_waiting_boundary_retry(Some((200, 30, until))));

    assert_eq!(tracker2.prepare_boundary(None), None);
    assert!(!tracker2.is_waiting_boundary_retry(Some((200, 30, until))));

    // on_season_rollover() 後は直前が Active でも終了境界が誤発火しない
    let mut rollover_tracker = TickBoundaryTracker::new(true);
    rollover_tracker.commit_phase(SeasonPhase::Active, true);
    rollover_tracker.on_season_rollover();
    assert_eq!(rollover_tracker.prepare_boundary(Some(300)), None);

    // 既存シーズン再起動時は初回のみ終了境界キャッチアップが有効（分跨ぎも含む）、2回目以降は発火しない
    let mut resumed_tracker = TickBoundaryTracker::new(true);
    assert_eq!(resumed_tracker.prepare_boundary(Some(400)), Some(400));
    resumed_tracker.clear_pending_boundary();
    assert_eq!(resumed_tracker.prepare_boundary(Some(401)), None);

    // 新規シーズン起動時は初回から終了境界キャッチアップを発火しない
    let mut fresh_tracker = TickBoundaryTracker::new(false);
    assert_eq!(fresh_tracker.prepare_boundary(Some(500)), None);
}
#[test]
fn catchup_suppression_helpers_prevent_same_minute_and_auto_resume_burst() {
    use chrono::TimeZone;

    let t_1430_20 = Utc.with_ymd_and_hms(2026, 11, 21, 5, 30, 20).unwrap();
    let mk_1430 = t_1430_20.timestamp() / 60;
    let min_mk = next_minute_after(t_1430_20);
    assert_eq!(min_mk, mk_1430 + 1);
    assert!(mk_1430 < min_mk, "同分内のスロットは遡及対象から除外されるべきです");

    assert!(should_suppress_catchup_on_active_transition(
        Some(SeasonPhase::Frozen),
        SeasonPhase::Active
    ));
    assert!(should_suppress_catchup_on_active_transition(
        Some(SeasonPhase::Preparation),
        SeasonPhase::Active
    ));
    assert!(!should_suppress_catchup_on_active_transition(
        Some(SeasonPhase::Active),
        SeasonPhase::Active
    ));
    assert!(!should_suppress_catchup_on_active_transition(
        None,
        SeasonPhase::Active
    ));
    assert!(!should_suppress_catchup_on_active_transition(
        Some(SeasonPhase::Active),
        SeasonPhase::Frozen
    ));
}
#[test]
fn tick_schedule_fingerprint_ignores_max_ticks_changes() {
    let rules_a = crate::board::GameRulesConfig::default();
    let mut rules_b = rules_a;
    rules_b.max_ticks = rules_a.max_ticks + 20;
    let fp_a = SeasonSchedule::from_rules(rules_a);
    let fp_b = SeasonSchedule::from_rules(rules_b);
    assert_eq!(fp_a, fp_b, "max_ticks のみの変更ではスケジュール境界をリセットしてはいけません");

    rules_b.tick_interval_minutes = 60;
    let fp_c = SeasonSchedule::from_rules(rules_b);
    assert_ne!(fp_a, fp_c);
}
#[tokio::test]
async fn persisted_tick_catchup_boundary_survives_restart_and_preserves_legitimate_catchup() {
    use chrono::TimeZone;
    let (temp_dir, cfg) = temp_bootstrap_config("catchup_boundary");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    // 10分間隔のティック設定にし、いったん凍結フェーズへ切り替える
    {
        let mut rules = ctx.state.current_game_rules();
        rules.tick_interval_minutes = 10;
        let json = serde_json::to_string(&rules).unwrap();
        let mut tx = db::begin_immediate(&ctx.state.pool).await.unwrap();
        db::save_setting_in_tx(&mut tx, "game_rules", &json).await.unwrap();
        tx.commit().await.unwrap();
        *ctx.state.game_rules.write() = rules;
    }
    let t_freeze = Utc.with_ymd_and_hms(2026, 5, 10, 11, 55, 0).unwrap();
    crate::api::apply_phase_override_change_at(&ctx.state, Some(SeasonPhase::Frozen), t_freeze)
        .await
        .unwrap();

    // 12:02 に開催復帰（12:00 のスロットは 10 分猶予内だが、復帰前のため補完禁止境界 12:03 となる）
    let t_reopen = Utc.with_ymd_and_hms(2026, 5, 10, 12, 2, 0).unwrap();
    crate::api::apply_phase_override_change_at(&ctx.state, Some(SeasonPhase::Active), t_reopen)
        .await
        .unwrap();
    let expected_min_mk = (t_reopen.timestamp() / 60) + 1;
    assert_eq!(
        db::load_setting_strict(&ctx.state.pool, "tick_catchup_min_minute")
            .await
            .unwrap()
            .as_deref(),
        Some(expected_min_mk.to_string().as_str())
    );
    ctx.state.pool.close().await;
    drop(ctx);

    // 12:03 に再起動しても補完禁止境界が復元されること
    let t_restart = Utc.with_ymd_and_hms(2026, 5, 10, 12, 3, 0).unwrap();
    let ctx2 = bootstrap_server_with_clock(cfg, move || t_restart)
        .await
        .expect("再起動が成功すること");
    assert!(ctx2.is_resumed_existing_season);
    assert_eq!(*ctx2.state.tick_catchup_min_minute.read(), Some(expected_min_mk));

    // 復帰前の 12:00 スロットは猶予内でも補完されないこと
    let slot_before = Utc.with_ymd_and_hms(2026, 5, 10, 12, 0, 0).unwrap();
    let blocked = ctx2
        .state
        .execute_scheduled_tick_for_slot(
            false,
            slot_before.timestamp() / 60,
            None,
            slot_before,
            t_restart,
        )
        .await
        .unwrap();
    assert!(
        blocked.is_none(),
        "開催復帰前のスロットは再起動後も補完されてはいけません"
    );

    // 境界後の 12:10 スロットは 12:12 時点で正当に補完されること
    let slot_after = Utc.with_ymd_and_hms(2026, 5, 10, 12, 10, 0).unwrap();
    let t_later = Utc.with_ymd_and_hms(2026, 5, 10, 12, 12, 0).unwrap();
    let allowed = ctx2
        .state
        .execute_scheduled_tick_for_slot(
            false,
            slot_after.timestamp() / 60,
            None,
            slot_after,
            t_later,
        )
        .await
        .unwrap();
    assert!(
        allowed.is_some(),
        "境界以降の正当な遅延補完は維持されるべきです"
    );

    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn end_boundary_tick_respects_catchup_min_minute_and_preserves_legitimate_end_tick() {
    use chrono::TimeZone;
    let (temp_dir, cfg) = temp_bootstrap_config("end_boundary_catchup");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg, move || t_init)
        .await
        .expect("初回起動が成功すること");

    let cycle_id = ctx.state.current_cycle_id();
    let schedule = ctx.state.current_schedule();
    let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
    let end_mk = end_dt.timestamp() / 60;
    let now_after_end = end_dt + chrono::Duration::minutes(2);
    let now_after_mk = now_after_end.timestamp() / 60;

    // 1) 日程変更等により終了境界より後に補完禁止境界が設定された場合、終了境界Tickも抑止される
    *ctx.state.tick_catchup_min_minute.write() = Some(now_after_mk + 1);
    let blocked = ctx
        .state
        .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, now_after_end)
        .await
        .unwrap();
    assert!(
        blocked.is_none(),
        "補完禁止境界より前の終了境界Tickは抑止されるべきです"
    );

    // 2) 境界が終了時刻以前（正当な終了Tickの補完）なら実行される
    *ctx.state.tick_catchup_min_minute.write() = Some(end_mk - 10);
    let allowed = ctx
        .state
        .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, now_after_end)
        .await
        .unwrap();
    assert!(
        allowed.is_some(),
        "正当な終了境界Tickの補完は維持されるべきです"
    );

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn catchup_boundary_uses_post_lock_clock_across_minute_rollover_and_restart() {
    use chrono::TimeZone;
    let (temp_dir, cfg) = temp_bootstrap_config("catchup_lock_minute_rollover");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    // 1分間隔のティックにして凍結状態にする
    {
        let mut rules = ctx.state.current_game_rules();
        rules.tick_interval_minutes = 1;
        let json = serde_json::to_string(&rules).unwrap();
        let mut tx = db::begin_immediate(&ctx.state.pool).await.unwrap();
        db::save_setting_in_tx(&mut tx, "game_rules", &json)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        *ctx.state.game_rules.write() = rules;
    }
    let t_freeze = Utc.with_ymd_and_hms(2026, 5, 10, 11, 55, 0).unwrap();
    crate::api::apply_phase_override_change_at(&ctx.state, Some(SeasonPhase::Frozen), t_freeze)
        .await
        .unwrap();

    // 固定時計を 12:00:59 にして action_mutex を保持した状態で開催復帰を開始し、ロック待ち中に 12:01:02 へ分またぎさせる
    let shared_clock = Arc::new(parking_lot::Mutex::new(
        Utc.with_ymd_and_hms(2026, 5, 10, 12, 0, 59).unwrap(),
    ));
    let held_lock = ctx.state.action_mutex.lock().await;
    let st_reopen = Arc::clone(&ctx.state);
    let clk_reopen = Arc::clone(&shared_clock);
    let reopen_task = tokio::spawn(async move {
        crate::api::apply_phase_override_change_with_clock(
            &st_reopen,
            Some(SeasonPhase::Active),
            move || *clk_reopen.lock(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!reopen_task.is_finished());

    // ロック解放前に時計を 12:01:02 へ進める（排他取得後の時刻は 12:01:02 -> 境界は 12:02 であるべき）
    let t_after_lock = Utc.with_ymd_and_hms(2026, 5, 10, 12, 1, 2).unwrap();
    *shared_clock.lock() = t_after_lock;
    drop(held_lock);
    reopen_task.await.unwrap().unwrap();

    let expected_min_mk = (t_after_lock.timestamp() / 60) + 1; // 12:02
    assert_eq!(
        *ctx.state.tick_catchup_min_minute.read(),
        Some(expected_min_mk),
        "ロック待ちで分をまたいだ場合、排他取得後の時刻 (12:01) に基づく境界 (12:02) が設定されるべきです"
    );

    // 日程変更でも同様にロック待ち中の分またぎ（12:01:59 -> 12:02:02 -> 境界 12:03）が反映されることを確認
    *shared_clock.lock() = Utc.with_ymd_and_hms(2026, 5, 10, 12, 1, 59).unwrap();
    let held_lock2 = ctx.state.action_mutex.lock().await;
    let st_rules = Arc::clone(&ctx.state);
    let clk_rules = Arc::clone(&shared_clock);
    let mut next_rules = ctx.state.current_game_rules();
    next_rules.tick_interval_minutes = 5;
    let rules_task = tokio::spawn(async move {
        crate::api::apply_rules_config_change_with_clock(&st_rules, next_rules, move || {
            *clk_rules.lock()
        })
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!rules_task.is_finished());
    let t_after_lock2 = Utc.with_ymd_and_hms(2026, 5, 10, 12, 2, 2).unwrap();
    *shared_clock.lock() = t_after_lock2;
    drop(held_lock2);
    rules_task.await.unwrap().unwrap();

    let expected_min_mk2 = (t_after_lock2.timestamp() / 60) + 1; // 12:03
    assert_eq!(
        *ctx.state.tick_catchup_min_minute.read(),
        Some(expected_min_mk2)
    );
    ctx.state.pool.close().await;
    drop(ctx);

    // 12:03 に再起動しても境界 12:03 が復元され、12:00 スロットは補完されず 12:05 スロットは補完されること
    let t_restart = Utc.with_ymd_and_hms(2026, 5, 10, 12, 3, 0).unwrap();
    let ctx2 = bootstrap_server_with_clock(cfg, move || t_restart)
        .await
        .expect("再起動が成功すること");
    assert_eq!(
        *ctx2.state.tick_catchup_min_minute.read(),
        Some(expected_min_mk2)
    );
    let slot_old = Utc.with_ymd_and_hms(2026, 5, 10, 12, 0, 0).unwrap();
    assert!(
        ctx2.state
            .execute_scheduled_tick_for_slot(false, slot_old.timestamp() / 60, None, slot_old, t_restart)
            .await
            .unwrap()
            .is_none(),
        "再起動後も境界前のスロット (12:00) は補完されてはいけません"
    );
    let slot_new = Utc.with_ymd_and_hms(2026, 5, 10, 12, 5, 0).unwrap();
    let t_later = Utc.with_ymd_and_hms(2026, 5, 10, 12, 6, 0).unwrap();
    assert!(
        ctx2.state
            .execute_scheduled_tick_for_slot(false, slot_new.timestamp() / 60, None, slot_new, t_later)
            .await
            .unwrap()
            .is_some(),
        "再起動後に境界以降のスロット (12:05) は正当に補完されるべきです"
    );

    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn delayed_schedule_change_detection_at_end_minute_runs_end_tick_once_continuously_and_after_restart() {
    use chrono::TimeZone;

    // 稼働継続時と再起動時の両方で、終了1分前の日程変更を監視側が終了分に遅延検知しても
    // 正当な終了境界Tickが候補選定され、1回だけ実行されることを検証する。
    for restart_before_end in [false, true] {
        let label = if restart_before_end {
            "delayed_sched_end_restart"
        } else {
            "delayed_sched_end_continuous"
        };
        let (temp_dir, cfg) = temp_bootstrap_config(label);
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let cycle_id = ctx.state.current_cycle_id();
        let schedule = ctx.state.current_schedule();
        let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
        let end_mk = end_dt.timestamp() / 60;
        let t_before_change = end_dt - chrono::Duration::minutes(2);
        let t_change = end_dt - chrono::Duration::seconds(30); // 終了の1分前 (end_mk - 1)

        // 稼働継続時の監視ループを終了2分前 (Active) で1回進めておき、prev_phase=Active・旧 reset_gen を保持させる
        let mut watch_state = TickWatchState::new(
            &ctx.state,
            true,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_before_change,
        );
        let _ = watch_state
            .select_tick_candidate(&ctx.state, t_before_change)
            .await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);

        // 終了1分前 (end_mk - 1) に日程（tick_interval_minutes = 10）を変更する -> 永続境界は end_mk
        let mut next_rules = ctx.state.current_game_rules();
        next_rules.tick_interval_minutes = 10;
        crate::api::apply_rules_config_change_with_clock(&ctx.state, next_rules, move || t_change)
            .await
            .unwrap();
        assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(end_mk));

        // 境界より前の実際に有効な定期枠 (end_dt - 10分) は、境界がなければ補完対象となる枠である
        let older_slot = end_dt - chrono::Duration::minutes(10);
        let older_mk = older_slot.timestamp() / 60;
        let next_schedule = ctx.state.current_schedule();
        assert_eq!(
            crate::season::latest_scheduled_slot_within_anchor(
                t_change,
                next_rules.tick_interval_minutes,
                ctx.state.refill_anchor_utc(next_schedule),
                crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES,
            ),
            Some(older_slot),
            "検証用の境界前スロットは実際に有効な定期枠でなければなりません"
        );
        // 境界より前の有効定期枠が候補選定・確定の両方で拒否されること（遅延検知テスト用 watch_state とは分離して検証）
        let mut ws_before_end = TickWatchState::new(
            &ctx.state,
            true,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_change,
        );
        ws_before_end
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);
        let (older_cand, _) = ws_before_end.select_tick_candidate(&ctx.state, t_change).await;
        assert!(
            older_cand.is_none(),
            "補完禁止境界より前の有効定期枠は候補選定で拒否されるべきです"
        );
        assert!(
            ctx.state
                .execute_scheduled_tick_for_slot(
                    false,
                    older_mk,
                    None,
                    older_slot,
                    t_change,
                )
                .await
                .unwrap()
                .is_none(),
            "補完禁止境界より前の有効定期枠は確定処理でも拒否されるべきです"
        );

        let (state_for_end, mut ws_for_end, _lock_for_end) = if restart_before_end {
            ctx.state.pool.close().await;
            drop(ctx);
            let ctx2 = bootstrap_server_with_clock(cfg.clone(), move || end_dt)
                .await
                .expect("再起動が成功すること");
            assert_eq!(*ctx2.state.tick_catchup_min_minute.read(), Some(end_mk));
            let ws2 = TickWatchState::new(
                &ctx2.state,
                ctx2.is_resumed_existing_season,
                ctx2.init_last_tick_hour,
                ctx2.init_last_tick_minute,
                end_dt,
            );
            (ctx2.state, ws2, ctx2.db_lock)
        } else {
            (ctx.state, watch_state, ctx.db_lock)
        };

        // 監視側が終了分 (end_dt) に変更を遅延検知しても、候補選定で正当な終了Tickが選ばれること
        let (cand1, _) = ws_for_end.select_tick_candidate(&state_for_end, end_dt).await;
        let (slot_dt, slot_mk, hour_key, is_boundary) =
            cand1.expect("終了1分前の日程変更を終了分に検知しても正当な終了Tickが候補選定されるべきです");
        assert!(is_boundary);
        assert_eq!(slot_mk, end_mk);

        let exec1 = state_for_end
            .execute_scheduled_tick_for_slot(is_boundary, slot_mk, hour_key, slot_dt, end_dt)
            .await
            .unwrap();
        assert!(exec1.is_some(), "正当な終了Tickが1回実行されるべきです");
        ws_for_end
            .record_tick_succeeded(&state_for_end, slot_mk, hour_key)
            .await;
        ws_for_end
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, true);

        // 同一終了分で再度候補選定しても2回目は選ばれないこと
        let t_after_end = end_dt + chrono::Duration::seconds(10);
        let (cand2, _) = ws_for_end
            .select_tick_candidate(&state_for_end, t_after_end)
            .await;
        assert!(
            cand2.is_none(),
            "正当な終了Tickは1回だけ実行され、2回目は候補選定されてはいけません"
        );

        // 新規シーズン切替・マップ再生成の抑止は維持されること
        *state_for_end.map_regenerated_at.write() = Some(end_dt);
        assert_eq!(
            ws_for_end.effective_min_catchup(&state_for_end),
            Some(end_mk + 1),
            "マップ再生成時は再生成分+1の抑止境界が維持されるべきです"
        );
        *state_for_end.tick_catchup_min_minute.write() = Some(end_mk + 6);
        ws_for_end.on_season_rollover(&state_for_end, end_dt + chrono::Duration::minutes(5));
        assert_eq!(
            ws_for_end.effective_min_catchup(&state_for_end),
            Some(end_mk + 6),
            "新規シーズン切替時はTXで確定した補完禁止境界が維持されるべきです"
        );

        // 終了Tick成功後にサーバーを再起動しても、永続化済み last_tick_minute により同じ枠が再実行されないこと
        state_for_end.pool.close().await;
        drop(_lock_for_end);
        let ctx_after_end = bootstrap_server_with_clock(cfg, move || t_after_end)
            .await
            .expect("終了Tick後の再起動が成功すること");
        assert_eq!(
            ctx_after_end.init_last_tick_minute,
            Some(end_mk),
            "終了Tickの実行済み分キーが永続化・復元されるべきです"
        );
        let mut ws_after_end = TickWatchState::new(
            &ctx_after_end.state,
            ctx_after_end.is_resumed_existing_season,
            ctx_after_end.init_last_tick_hour,
            ctx_after_end.init_last_tick_minute,
            t_after_end,
        );
        let (cand_after_restart, _) = ws_after_end
            .select_tick_candidate(&ctx_after_end.state, t_after_end)
            .await;
        assert!(
            cand_after_restart.is_none(),
            "終了Tick成功後の再起動で同じ終了枠が候補選定されてはいけません"
        );
        assert!(
            ctx_after_end
                .state
                .execute_scheduled_tick_for_slot(true, end_mk, hour_key, slot_dt, t_after_end)
                .await
                .unwrap()
                .is_none(),
            "終了Tick成功後の再起動で同じ終了枠が再実行されてはいけません"
        );

        ctx_after_end.state.pool.close().await;
        drop(ctx_after_end);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn manual_freeze_release_before_end_runs_end_tick_once_continuously_and_after_restart() {
    use chrono::TimeZone;

    // 終了直前に手動凍結を解除して自動開催へ復帰し、監視の次回観測が終了分になっても
    // 稼働継続・終了前再起動の両方で終了Tickが1回だけ実行され、境界前枠拒否と再起動後非再実行が守られることを検証する。
    for restart_before_end in [false, true] {
        let label = if restart_before_end {
            "freeze_release_end_restart"
        } else {
            "freeze_release_end_continuous"
        };
        let (temp_dir, cfg) = temp_bootstrap_config(label);
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        // 境界前の実際に有効な定期枠を猶予内で検証するため5分間隔にする
        let mut rules = ctx.state.current_game_rules();
        rules.tick_interval_minutes = 5;
        crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_init)
            .await
            .unwrap();

        let cycle_id = ctx.state.current_cycle_id();
        let schedule = ctx.state.current_schedule();
        let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
        let end_mk = end_dt.timestamp() / 60;
        let t_freeze = end_dt - chrono::Duration::minutes(2);
        let t_release = end_dt - chrono::Duration::seconds(30); // 終了の1分前 (end_mk - 1)

        // 終了2分前に手動凍結へ切り替え、稼働継続用の監視ループに手動凍結を観測させる
        crate::api::apply_phase_override_change_with_clock(
            &ctx.state,
            Some(SeasonPhase::Frozen),
            move || t_freeze,
        )
        .await
        .unwrap();
        let mut watch_state = TickWatchState::new(
            &ctx.state,
            true,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_freeze,
        );
        let (frozen_cand, _) = watch_state.select_tick_candidate(&ctx.state, t_freeze).await;
        assert!(frozen_cand.is_none());
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, false);

        // 終了1分前に手動凍結を解除して自動開催へ復帰 -> 永続境界は end_mk
        let resumed_phase = crate::api::apply_phase_override_change_with_clock(
            &ctx.state,
            None,
            move || t_release,
        )
        .await
        .unwrap();
        assert_eq!(resumed_phase, SeasonPhase::Active);
        assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(end_mk));

        // 境界より前の実際に有効な定期枠 (end_dt - 5分) は候補選定・確定ともに拒否されること
        let older_slot = end_dt - chrono::Duration::minutes(5);
        let older_mk = older_slot.timestamp() / 60;
        assert_eq!(
            crate::season::latest_scheduled_slot_within_anchor(
                t_release,
                rules.tick_interval_minutes,
                ctx.state.refill_anchor_utc(schedule),
                crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES,
            ),
            Some(older_slot)
        );
        let mut ws_before_end = TickWatchState::new(
            &ctx.state,
            true,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_release,
        );
        let (older_cand, _) = ws_before_end
            .select_tick_candidate(&ctx.state, t_release)
            .await;
        assert!(
            older_cand.is_none(),
            "手動凍結解除後の補完禁止境界より前の有効定期枠は候補選定で拒否されるべきです"
        );
        assert!(
            ctx.state
                .execute_scheduled_tick_for_slot(false, older_mk, None, older_slot, t_release)
                .await
                .unwrap()
                .is_none(),
            "手動凍結解除後の補完禁止境界より前の有効定期枠は確定処理でも拒否されるべきです"
        );

        let (state_for_end, mut ws_for_end, _lock_for_end) = if restart_before_end {
            ctx.state.pool.close().await;
            drop(ctx);
            let ctx2 = bootstrap_server_with_clock(cfg.clone(), move || end_dt)
                .await
                .expect("終了前再起動が成功すること");
            assert_eq!(*ctx2.state.tick_catchup_min_minute.read(), Some(end_mk));
            let ws2 = TickWatchState::new(
                &ctx2.state,
                ctx2.is_resumed_existing_season,
                ctx2.init_last_tick_hour,
                ctx2.init_last_tick_minute,
                end_dt,
            );
            (ctx2.state, ws2, ctx2.db_lock)
        } else {
            (ctx.state, watch_state, ctx.db_lock)
        };

        // 監視の次回観測が終了分 (end_dt) でも、確定済みフェーズ復帰が反映されて終了Tickが候補選定されること
        let (cand1, _) = ws_for_end.select_tick_candidate(&state_for_end, end_dt).await;
        let (slot_dt, slot_mk, hour_key, is_boundary) = cand1.expect(
            "終了直前に手動凍結を解除して自動開催へ復帰した直後の終了分では終了Tickが候補選定されるべきです",
        );
        assert!(is_boundary);
        assert_eq!(slot_mk, end_mk);

        let exec1 = state_for_end
            .execute_scheduled_tick_for_slot(is_boundary, slot_mk, hour_key, slot_dt, end_dt)
            .await
            .unwrap();
        assert!(exec1.is_some(), "正当な終了Tickが1回実行されるべきです");
        ws_for_end
            .record_tick_succeeded(&state_for_end, slot_mk, hour_key)
            .await;
        ws_for_end
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, true);

        let t_after_end = end_dt + chrono::Duration::seconds(10);
        let (cand2, _) = ws_for_end
            .select_tick_candidate(&state_for_end, t_after_end)
            .await;
        assert!(
            cand2.is_none(),
            "稼働継続中に同じ終了枠が2回候補選定されてはいけません"
        );

        // 終了Tick成功後に再起動しても同じ終了枠が再実行されないこと
        state_for_end.pool.close().await;
        drop(_lock_for_end);
        let ctx_after_end = bootstrap_server_with_clock(cfg, move || t_after_end)
            .await
            .expect("終了Tick後の再起動が成功すること");
        assert_eq!(ctx_after_end.init_last_tick_minute, Some(end_mk));
        let mut ws_after_end = TickWatchState::new(
            &ctx_after_end.state,
            ctx_after_end.is_resumed_existing_season,
            ctx_after_end.init_last_tick_hour,
            ctx_after_end.init_last_tick_minute,
            t_after_end,
        );
        let (cand_after_restart, _) = ws_after_end
            .select_tick_candidate(&ctx_after_end.state, t_after_end)
            .await;
        assert!(
            cand_after_restart.is_none(),
            "終了Tick成功後の再起動で同じ終了枠が候補選定されてはいけません"
        );
        assert!(
            ctx_after_end
                .state
                .execute_scheduled_tick_for_slot(true, end_mk, hour_key, slot_dt, t_after_end)
                .await
                .unwrap()
                .is_none(),
            "終了Tick成功後の再起動で同じ終了枠が再実行されてはいけません"
        );

        ctx_after_end.state.pool.close().await;
        drop(ctx_after_end);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 終了後に手動凍結を解除して直接自然凍結へ戻った場合（Active未経由）は、
    // 稼働継続中だけでなくDBを閉じて再起動した後も未実行の終了枠が候補選定・確定ともに拒否されること
    let (temp_dir, cfg) = temp_bootstrap_config("freeze_release_after_end_no_tick");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");
    let end_dt = crate::season::cycle_end_utc(ctx.state.current_cycle_id(), ctx.state.current_schedule());
    let end_mk = end_dt.timestamp() / 60;
    let t_freeze = end_dt - chrono::Duration::minutes(2);
    let t_after_end = end_dt + chrono::Duration::seconds(10);
    let t_check = t_after_end + chrono::Duration::seconds(1);

    crate::api::apply_phase_override_change_with_clock(
        &ctx.state,
        Some(SeasonPhase::Frozen),
        move || t_freeze,
    )
    .await
    .unwrap();
    let mut watch_state = TickWatchState::new(
        &ctx.state,
        true,
        ctx.init_last_tick_hour,
        ctx.init_last_tick_minute,
        t_freeze,
    );
    let _ = watch_state.select_tick_candidate(&ctx.state, t_freeze).await;
    watch_state
        .boundary_tracker
        .commit_phase(SeasonPhase::Frozen, false);

    let phase_after_release = crate::api::apply_phase_override_change_with_clock(
        &ctx.state,
        None,
        move || t_after_end,
    )
    .await
    .unwrap();
    assert_eq!(phase_after_release, SeasonPhase::Frozen);
    assert_eq!(
        *ctx.state.tick_catchup_min_minute.read(),
        Some(end_mk + 1),
        "終了後の手動凍結解除では終了枠を除外する補完禁止境界が設定されるべきです"
    );

    let (cand_direct_frozen, _) = watch_state
        .select_tick_candidate(&ctx.state, t_check)
        .await;
    assert!(
        cand_direct_frozen.is_none(),
        "終了後に手動凍結を解除して直接自然凍結へ戻った場合は終了Tickが候補選定されてはいけません"
    );

    // DBを閉じて再起動しても、永続化された補完禁止境界により候補選定・実行時再検証の両方が終了枠を拒否すること
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx_restarted = bootstrap_server_with_clock(cfg, move || t_check)
        .await
        .expect("終了後手動凍結解除後の再起動が成功すること");
    assert_eq!(
        *ctx_restarted.state.tick_catchup_min_minute.read(),
        Some(end_mk + 1),
        "再起動後も終了枠を除外する補完禁止境界が復元されるべきです"
    );
    let mut ws_restarted = TickWatchState::new(
        &ctx_restarted.state,
        ctx_restarted.is_resumed_existing_season,
        ctx_restarted.init_last_tick_hour,
        ctx_restarted.init_last_tick_minute,
        t_check,
    );
    let (cand_restarted, _) = ws_restarted
        .select_tick_candidate(&ctx_restarted.state, t_check)
        .await;
    assert!(
        cand_restarted.is_none(),
        "終了後の手動凍結解除後に再起動しても、未実行の終了枠が候補選定されてはいけません"
    );
    assert!(
        ctx_restarted
            .state
            .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, t_check)
            .await
            .unwrap()
            .is_none(),
        "終了後の手動凍結解除後に再起動しても、未実行の終了枠が確定実行されてはいけません"
    );

    ctx_restarted.state.pool.close().await;
    drop(ctx_restarted);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn admin_save_before_opening_sync_preserves_the_log_across_restart() {
    use axum::extract::{ConnectInfo, State};
    use axum::http::HeaderMap;
    use axum::Json;

    let opening = season::cycle_start_utc(2, SeasonSchedule::default());
    let before = opening - chrono::Duration::seconds(10);
    let now = opening + chrono::Duration::seconds(1);
    let mut counts = Vec::new();
    for operation in ["auto", "rules", "all"] {
        let (dir, cfg) = temp_bootstrap_config("opening_sync");
        let state = bootstrap_server_with_clock(cfg.clone(), || before).await.unwrap().state;
        assert!(state.is_phase_already_synced(1, SeasonPhase::Preparation));
        let mut rules = state.current_game_rules();
        rules.recolor_penalty_window_minutes = if rules.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
        // 開幕後、監視タスクが遷移を記録するより先に、フェーズを変えない管理操作を行う。
        match operation {
            "auto" => {
                crate::api::apply_phase_override_change_at(&state, None, now).await.unwrap();
            }
            "rules" => {
                crate::api::apply_rules_config_change_with_clock(&state, rules, move || now)
                    .await.unwrap();
            }
            _ => {
                let session = rand::random::<u128>().to_string();
                state.cache_admin_session(session.clone(), "admin".into(), Utc::now().timestamp() + 3600).await;
                let mut headers = HeaderMap::new();
                headers.insert("x-admin-token", session.parse().unwrap());
                let response = crate::api::admin_update_all_config_with_clock(
                    ConnectInfo("127.0.0.1:8080".parse().unwrap()),
                    State(state.clone()),
                    headers,
                    Json(crate::api::AdminUpdateAllConfigPayload {
                        ap_config: state.current_ap_config(),
                        cost_config: state.current_cost_config(),
                        game_rules: rules,
                        ap_config_patch: None,
                        cost_config_patch: None,
                        game_rules_patch: None,
                    }),
                    move || now,
                ).await;
                assert!(response.status().is_success());
            }
        }
        state.pool.close().await;
        let state = bootstrap_server_with_clock(cfg, || now).await.unwrap().state;
        assert!(state.is_phase_already_synced(1, SeasonPhase::Active));
        assert!(!state.sync_phase_transition_if_needed(now).await);
        let logs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM player_logs WHERE summary = 'フェーズ移行 → 開催'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        counts.push((operation, logs));
        state.pool.close().await;
        let _ = std::fs::remove_dir_all(dir);
    }
    assert_eq!(counts, [("auto", 1), ("rules", 1), ("all", 1)]);
}

#[tokio::test]
async fn unrelated_rules_save_and_auto_respec_after_natural_end_preserve_end_tick() {
    use chrono::TimeZone;

    // 自然終了後、監視が終了枠を選ぶ前に「日程と無関係なルール保存」や「自動モードの再指定」が入っても、
    // 既存の自動開催状態や開催復帰情報が凍結で上書きされず、正当な終了Tickが1回だけ実行されることを検証する。
    for (op_name, use_auto_respec, from_manual_freeze_release) in [
        ("unrelated_rules_after_active", false, false),
        ("auto_respec_after_active", true, false),
        ("unrelated_rules_after_release", false, true),
        ("auto_respec_after_release", true, true),
    ] {
        let (temp_dir, cfg) = temp_bootstrap_config(op_name);
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let cycle_id = ctx.state.current_cycle_id();
        let schedule = ctx.state.current_schedule();
        let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
        let end_mk = end_dt.timestamp() / 60;
        let t_before = end_dt - chrono::Duration::minutes(2);
        let t_release = end_dt - chrono::Duration::seconds(30);
        let t_intervening = end_dt + chrono::Duration::seconds(5);
        let t_watch_end = end_dt + chrono::Duration::seconds(10);

        let mut watch_state = TickWatchState::new(
            &ctx.state,
            true,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_before,
        );

        if from_manual_freeze_release {
            // 終了2分前に手動凍結を監視へ観測させたあと、終了1分前に自動開催へ復帰させる
            crate::api::apply_phase_override_change_with_clock(
                &ctx.state,
                Some(SeasonPhase::Frozen),
                move || t_before,
            )
            .await
            .unwrap();
            let _ = watch_state.select_tick_candidate(&ctx.state, t_before).await;
            watch_state
                .boundary_tracker
                .commit_phase(SeasonPhase::Frozen, false);

            let resumed = crate::api::apply_phase_override_change_with_clock(
                &ctx.state,
                None,
                move || t_release,
            )
            .await
            .unwrap();
            assert_eq!(resumed, SeasonPhase::Active);
            assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(end_mk));
        } else {
            // 終了2分前に通常の自動開催を監視へ観測させる
            let _ = watch_state.select_tick_candidate(&ctx.state, t_before).await;
            watch_state
                .boundary_tracker
                .commit_phase(SeasonPhase::Active, true);
        }

        // 自然終了直後、監視が終了枠を選ぶ前に日程と無関係なルール保存または自動モードの再指定を挟む
        let saved_phase = db::load_setting(&ctx.state.pool, "last_synced_phase").await;
        if use_auto_respec {
            let phase = crate::api::apply_phase_override_change_with_clock(
                &ctx.state,
                None,
                move || t_intervening,
            )
            .await
            .unwrap();
            assert_eq!(phase, SeasonPhase::Frozen);
        } else {
            let mut rules = ctx.state.current_game_rules();
            rules.recolor_penalty_window_minutes =
                if rules.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
            crate::api::apply_rules_config_change_with_clock(
                &ctx.state,
                rules,
                move || t_intervening,
            )
            .await
            .unwrap();
        }

        // 単なる自動モード再指定や無関係ルール保存で正当な終了枠 (end_mk) が補完禁止境界に除外されていないこと
        assert_eq!(
            db::load_setting(&ctx.state.pool, "last_synced_phase").await,
            saved_phase,
            "{op_name}: 終了Tickより先に凍結を同期しないこと",
        );
        assert!(
            ctx.state
                .tick_catchup_min_minute
                .read()
                .is_none_or(|min_mk| min_mk <= end_mk),
            "{}: 正当な終了枠が補完禁止境界で除外されてはいけません",
            op_name
        );

        // 監視が終了分を観測すると、正当な終了Tickが候補選定され1回だけ実行されること
        let (cand1, _) = watch_state
            .select_tick_candidate(&ctx.state, t_watch_end)
            .await;
        let (slot_dt, slot_mk, hour_key, is_boundary) = cand1.unwrap_or_else(|| {
            panic!("{}: 正当な終了Tickが候補選定されるべきです", op_name)
        });
        assert!(is_boundary);
        assert_eq!(slot_mk, end_mk);

        let exec1 = ctx
            .state
            .execute_scheduled_tick_for_slot(is_boundary, slot_mk, hour_key, slot_dt, t_watch_end)
            .await
            .unwrap();
        assert!(exec1.is_some(), "{}: 正当な終了Tickが1回実行されるべきです", op_name);
        watch_state
            .record_tick_succeeded(&ctx.state, slot_mk, hour_key)
            .await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, true);

        // 同一終了分で2回目は候補選定されないこと
        let t_second = end_dt + chrono::Duration::seconds(20);
        let (cand2, _) = watch_state
            .select_tick_candidate(&ctx.state, t_second)
            .await;
        assert!(
            cand2.is_none(),
            "{}: 正当な終了Tickが2回候補選定されてはいけません",
            op_name
        );

        // 再起動後も同じ終了枠が再実行されないこと
        ctx.state.pool.close().await;
        drop(ctx);
        let ctx_after = bootstrap_server_with_clock(cfg, move || t_second)
            .await
            .expect("終了Tick後の再起動が成功すること");
        assert_eq!(ctx_after.init_last_tick_minute, Some(end_mk));
        let mut ws_after = TickWatchState::new(
            &ctx_after.state,
            ctx_after.is_resumed_existing_season,
            ctx_after.init_last_tick_hour,
            ctx_after.init_last_tick_minute,
            t_second,
        );
        let (cand_after, _) = ws_after
            .select_tick_candidate(&ctx_after.state, t_second)
            .await;
        assert!(cand_after.is_none());
        assert!(
            ctx_after
                .state
                .execute_scheduled_tick_for_slot(true, end_mk, hour_key, slot_dt, t_second)
                .await
                .unwrap()
                .is_none()
        );

        ctx_after.state.pool.close().await;
        drop(ctx_after);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn early_auto_freeze_then_unrelated_rules_save_after_natural_end_excludes_end_tick_after_restart() {
    use chrono::TimeZone;

    // 上限Tick到達で早期に自動凍結した後、自然終了を過ぎて日程と無関係なルールを保存して凍結フラグが解除されても、
    // 同じTXで終了枠を除外する補完禁止境界が永続化され、補完対象期間内の再起動で不要な終了Tickが実行されないことを検証する。
    let (temp_dir, cfg) = temp_bootstrap_config("early_auto_freeze_unrelated_rules_restart");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    let season_id = ctx.state.current_season_id();
    let cycle_id = ctx.state.current_cycle_id();
    let schedule = ctx.state.current_schedule();
    let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
    let end_mk = end_dt.timestamp() / 60;
    let t_early = end_dt - chrono::Duration::minutes(20);
    let t_after_end = end_dt + chrono::Duration::seconds(10);
    let t_check = t_after_end + chrono::Duration::seconds(1);

    // 1. 終了前に max_ticks を現在Tick以下へ下げて早期自動凍結させる
    let mut freeze_rules = ctx.state.current_game_rules();
    let current_ticks_at_early = ctx.state.actual_tick_number_at(t_early);
    freeze_rules.max_ticks = current_ticks_at_early.min(1).max(1);
    assert!(
        current_ticks_at_early >= freeze_rules.max_ticks,
        "早期自動凍結テストの前提として現在Tickがmax_ticks以上である必要があります"
    );
    crate::api::apply_rules_config_change_with_clock(&ctx.state, freeze_rules, move || t_early)
        .await
        .unwrap();
    assert_eq!(
        ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
        season_id,
        "上限Tick到達で早期自動凍結しているべきです"
    );
    assert_eq!(ctx.state.phase_at(t_early), SeasonPhase::Frozen);
    assert!(
        ctx.state
            .tick_catchup_min_minute
            .read()
            .is_none_or(|min_mk| min_mk <= end_mk)
    );

    // 2. 自然終了を過ぎた補完対象期間内に、日程と無関係なルールを保存する -> 自動凍結フラグ解除と同時に終了枠の除外境界が永続化される
    let mut unrelated_rules = ctx.state.current_game_rules();
    unrelated_rules.recolor_penalty_window_minutes =
        if unrelated_rules.recolor_penalty_window_minutes == 5 {
            6
        } else {
            5
        };
    crate::api::apply_rules_config_change_with_clock(
        &ctx.state,
        unrelated_rules,
        move || t_after_end,
    )
    .await
    .unwrap();
    assert_eq!(
        ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
        0,
        "自然凍結中のルール保存で自動凍結フラグは解除されるべきです"
    );
    assert_eq!(
        *ctx.state.tick_catchup_min_minute.read(),
        Some(end_mk + 1),
        "早期自動凍結から自然凍結へ移るルール保存で終了枠を除外する補完禁止境界が設定されるべきです"
    );

    // 3. DBを閉じて補完対象期間内に再起動しても、候補選定と直接実行の両方で終了枠が拒否されること
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx_restarted = bootstrap_server_with_clock(cfg, move || t_check)
        .await
        .expect("再起動が成功すること");
    assert_eq!(ctx_restarted.state.auto_frozen_season_id.load(Ordering::Acquire), 0);
    assert_eq!(
        *ctx_restarted.state.tick_catchup_min_minute.read(),
        Some(end_mk + 1),
        "再起動後も終了枠を除外する補完禁止境界が復元されるべきです"
    );
    let mut ws_restarted = TickWatchState::new(
        &ctx_restarted.state,
        ctx_restarted.is_resumed_existing_season,
        ctx_restarted.init_last_tick_hour,
        ctx_restarted.init_last_tick_minute,
        t_check,
    );
    let (cand_restarted, _) = ws_restarted
        .select_tick_candidate(&ctx_restarted.state, t_check)
        .await;
    assert!(
        cand_restarted.is_none(),
        "早期自動凍結後の自然終了＋無関係ルール保存のあとに再起動しても、終了枠が候補選定されてはいけません"
    );
    assert!(
        ctx_restarted
            .state
            .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, t_check)
            .await
            .unwrap()
            .is_none(),
        "早期自動凍結後の自然終了＋無関係ルール保存のあとに再起動しても、終了枠が直接実行されてはいけません"
    );

    ctx_restarted.state.pool.close().await;
    drop(ctx_restarted);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn new_season_catchup_boundary_persists_across_quick_restart_for_fresh_and_rollover() {
    // 1. 新規起動直後（12:01:00、12:00:00枠の補完猶予内）に短時間で再起動しても、
    //    連続運転と同じく直前枠が補完されず、次枠から候補選定されること
    let (temp_dir, cfg) = temp_bootstrap_config("new_season_catchup_persist");
    let default_schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let cycle_start = season::cycle_start_utc(2, default_schedule);
    let t_init = cycle_start + chrono::Duration::hours(2) + chrono::Duration::minutes(1);
    let t_check = t_init + chrono::Duration::minutes(1);
    let expected_min_mk = next_minute_after(t_init);

    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");
    assert_eq!(ctx.state.phase_at(t_init), SeasonPhase::Active);
    let t_next = chrono::DateTime::from_timestamp(ctx.state.next_refill_unix_at(t_check), 0).unwrap();
    assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(expected_min_mk));
    let mut ws_cont = TickWatchState::new(
        &ctx.state,
        ctx.is_resumed_existing_season,
        ctx.init_last_tick_hour,
        ctx.init_last_tick_minute,
        t_init,
    );
    let (cand_cont, _) = ws_cont.select_tick_candidate(&ctx.state, t_check).await;
    assert!(cand_cont.is_none(), "連続運転では新規起動直前の12:00枠を補完しないこと");

    ctx.state.pool.close().await;
    drop(ctx);

    let ctx_restarted = bootstrap_server_with_clock(cfg.clone(), move || t_check)
        .await
        .expect("短時間再起動が成功すること");
    assert!(ctx_restarted.is_resumed_existing_season);
    assert_eq!(
        *ctx_restarted.state.tick_catchup_min_minute.read(),
        Some(expected_min_mk),
        "新規起動の補完禁止境界が再起動後も復元されるべきです"
    );
    let mut ws_restarted = TickWatchState::new(
        &ctx_restarted.state,
        ctx_restarted.is_resumed_existing_season,
        ctx_restarted.init_last_tick_hour,
        ctx_restarted.init_last_tick_minute,
        t_check,
    );
    let (cand_restarted, _) = ws_restarted
        .select_tick_candidate(&ctx_restarted.state, t_check)
        .await;
    assert!(
        cand_restarted.is_none(),
        "再起動後も連続運転と一致し、12:00枠を補完しないこと"
    );
    let (cand_next, _) = ws_restarted
        .select_tick_candidate(&ctx_restarted.state, t_next)
        .await;
    assert!(
        cand_next.is_some(),
        "補完禁止境界以降の13:00枠は通常通り候補選定されること"
    );

    // 2. 起動時シーズン切替直後に短時間で再起動しても、新シーズンの補完禁止境界が保持されること
    let prev_cycle = ctx_restarted.state.current_cycle_id();
    db::save_setting(
        &ctx_restarted.state.pool,
        "last_active_cycle_id",
        &(prev_cycle - 1).to_string(),
    )
    .await
    .unwrap();
    ctx_restarted.state.pool.close().await;
    drop(ctx_restarted);

    let t_rollover = t_init + chrono::Duration::seconds(30);
    let expected_rollover_min_mk = next_minute_after(t_rollover);
    let ctx_roll = bootstrap_server_with_clock(cfg.clone(), move || t_rollover)
        .await
        .expect("起動時シーズン切替が成功すること");
    assert!(!ctx_roll.is_resumed_existing_season);
    assert_eq!(
        *ctx_roll.state.tick_catchup_min_minute.read(),
        Some(expected_rollover_min_mk)
    );
    ctx_roll.state.pool.close().await;
    drop(ctx_roll);

    let ctx_roll_restarted = bootstrap_server_with_clock(cfg, move || t_check)
        .await
        .expect("切替直後の再起動が成功すること");
    assert!(ctx_roll_restarted.is_resumed_existing_season);
    assert_eq!(
        *ctx_roll_restarted.state.tick_catchup_min_minute.read(),
        Some(expected_rollover_min_mk)
    );
    let mut ws_roll_restarted = TickWatchState::new(
        &ctx_roll_restarted.state,
        ctx_roll_restarted.is_resumed_existing_season,
        ctx_roll_restarted.init_last_tick_hour,
        ctx_roll_restarted.init_last_tick_minute,
        t_check,
    );
    let (cand_roll_restarted, _) = ws_roll_restarted
        .select_tick_candidate(&ctx_roll_restarted.state, t_check)
        .await;
    assert!(
        cand_roll_restarted.is_none(),
        "切替直後の再起動でも12:00枠を補完しないこと"
    );

    ctx_roll_restarted.state.pool.close().await;
    drop(ctx_roll_restarted);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn scheduled_tick_rechecks_clock_after_lock_rejects_normal_after_freeze_and_runs_boundary_once() {
    use std::sync::atomic::AtomicI64;

    let (temp_dir, cfg) = temp_bootstrap_config("tick_recheck_clock_after_lock");
    let default_schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let cycle_id = 2i64;
    let end_dt = season::cycle_end_utc(cycle_id, default_schedule);
    let end_mk = end_dt.timestamp() / 60;
    let t_init = end_dt - chrono::Duration::hours(2) + chrono::Duration::minutes(1);
    let normal_slot = end_dt - chrono::Duration::hours(1);
    let normal_mk = normal_slot.timestamp() / 60;

    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");
    // 補完禁止境界は normal_slot より前に戻し、凍結直前（end_dt - 5秒）では通常枠が有効な状態にする
    *ctx.state.tick_catchup_min_minute.write() = Some(normal_mk);

    // 1. 排他取得前は end_dt - 5秒（Active）だが、ロック解放後に時計が end_dt + 1秒（Frozen）へ進むケース
    let clock_unix = Arc::new(AtomicI64::new(end_dt.timestamp() - 5));
    let guard = ctx.state.action_mutex.lock().await;
    let st_clone = Arc::clone(&ctx.state);
    let clk_clone = Arc::clone(&clock_unix);
    let normal_task = tokio::spawn(async move {
        st_clone
            .execute_scheduled_tick_for_slot_with_clock(
                false,
                normal_mk,
                None,
                normal_slot,
                move || chrono::DateTime::from_timestamp(clk_clone.load(Ordering::Acquire), 0).unwrap(),
            )
            .await
    });
    tokio::task::yield_now().await;
    clock_unix.store(end_dt.timestamp() + 1, Ordering::Release);
    drop(guard);

    let normal_res = normal_task.await.unwrap().unwrap();
    assert!(
        normal_res.is_none(),
        "排他待ちで凍結時刻をまたいだ通常枠はロック後の時刻再検査で拒否されるべきです"
    );

    // 2. 終了境界の正当なTickは1回だけ実行され、2回目は拒否されること
    let boundary_first = ctx
        .state
        .execute_scheduled_tick_for_slot_with_clock(
            true,
            end_mk,
            None,
            end_dt,
            move || end_dt + chrono::Duration::seconds(1),
        )
        .await
        .unwrap();
    assert!(
        boundary_first.is_some(),
        "終了境界の正当なTickは1回実行されるべきです"
    );
    let boundary_second = ctx
        .state
        .execute_scheduled_tick_for_slot_with_clock(
            true,
            end_mk,
            None,
            end_dt,
            move || end_dt + chrono::Duration::seconds(2),
        )
        .await
        .unwrap();
    assert!(
        boundary_second.is_none(),
        "同じ終了境界Tickは2回実行されてはいけません"
    );

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn regenerate_map_uses_committed_phase_across_opening() {
    let (dir, cfg) = temp_bootstrap_config("regen_opening");
    let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let opening = season::cycle_start_utc(2, schedule);
    let before = opening - chrono::Duration::seconds(1);
    let ctx = bootstrap_server_with_clock(cfg, || before).await.unwrap();
    let state = &ctx.state;
    let sid = state.current_season_id();
    let mut events = state.broadcast_tx.subscribe();
    let sampled = std::cell::Cell::new(false);
    state.regenerate_map_with_clock(state.current_map_params(), false, || {
        if sampled.replace(true) { opening } else { before }
    }).await.unwrap();

    let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
    assert_eq!(event["type"], "map_regenerated");
    assert_eq!(event["phase"], "preparation");
    assert!(state.is_phase_already_synced(sid, SeasonPhase::Preparation));
    assert_eq!(db::load_setting(&state.pool, "last_synced_phase").await,
        Some(season::format_synced_phase_setting(sid, SeasonPhase::Preparation)));
    assert!(state.sync_phase_transition_if_needed(opening).await);
    assert!(!state.sync_phase_transition_if_needed(opening).await);
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND summary = 'フェーズ移行 → 開催'",
    ).bind(sid).fetch_one(&state.pool).await.unwrap(), 1);
    state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn new_board_initial_boost_and_phase_match_after_reset_and_rollover() {
    async fn check_boost(state: &crate::state::AppState, now: chrono::DateTime<Utc>) {
        assert_eq!(state.tick_number_at(now), 0);
        assert!(state.is_endgame_ap_boost_active_at(now));
        assert!(state.endgame_boost_active.load(Ordering::Acquire));
        assert_eq!(db::load_setting(&state.pool, "endgame_boost_active").await.as_deref(), Some("1"));
    }

    let (dir, cfg) = temp_bootstrap_config("initial_boost");
    let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let end = season::cycle_end_utc(1, schedule);
    let before = end - chrono::Duration::seconds(30);
    let ctx = bootstrap_server_with_clock(cfg.clone(), || before).await.unwrap();
    let state = &ctx.state;
    let mut ap = state.current_ap_config();
    ap.endgame_threshold_pct = 100;
    ap.endgame_ap_multiplier = 2.0;
    *state.ap_config.write() = ap;
    db::save_setting(&state.pool, "ap_config", &serde_json::to_string(&ap).unwrap()).await.unwrap();

    // 旧盤面の自動凍結を解除する再生成から次の監視までに自然終了をまたぐ。
    state.auto_frozen_season_id.store(state.current_season_id(), Ordering::Release);
    let mut watch = TickWatchState::new(state, false, None, None, before);
    watch.boundary_tracker.commit_phase(SeasonPhase::Frozen, false);
    let mut events = state.broadcast_tx.subscribe();
    state.regenerate_map_with_clock(state.current_map_params(), false, || before).await.unwrap();
    check_boost(state, before).await;
    let (candidate, _) = watch.select_tick_candidate(state, end).await;
    assert!(matches!(candidate, Some((_, _, _, true))));

    let next = season::cycle_start_utc(2, schedule);
    assert!(state.check_season_rollover_with_clock(|| next).await.unwrap());
    check_boost(state, next).await;
    for kind in ["map_regenerated", "season_reset"] {
        let event: serde_json::Value = serde_json::from_slice(&events.try_recv().unwrap()[1..]).unwrap();
        assert_eq!(event["type"], kind);
        assert_eq!(event["phase"], "active");
        assert_eq!(event["endgame_boost"], true);
        assert_eq!(event["effective_max_ap"], ap.effective_bounds(true).0);
    }
    state.pool.close().await;
    drop(ctx);

    let later = season::cycle_start_utc(3, schedule);
    let restarted = bootstrap_server_with_clock(cfg, || later).await.unwrap();
    assert!(!restarted.is_resumed_existing_season);
    check_boost(&restarted.state, later).await;
    restarted.state.pool.close().await;
    drop(restarted);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn clock_boundary_crossing_keeps_catchup_min_and_persisted_phase_consistent_with_restart() {
    use std::sync::atomic::AtomicUsize;

    // 1. 起動TX（slot - 1秒）と監視開始（slot + 1秒）の間で分境界をまたいでも、
    //    監視開始時刻で補完下限を上書きせず、連続稼働と即再起動で候補選定が一致すること
    let (temp_dir, cfg) = temp_bootstrap_config("clock_boundary_catchup");
    let default_schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let cycle_start = season::cycle_start_utc(2, default_schedule);
    let slot_dt = cycle_start + chrono::Duration::hours(2);
    let slot_mk = slot_dt.timestamp() / 60;
    let t_tx = slot_dt - chrono::Duration::seconds(1);
    let t_watch = slot_dt + chrono::Duration::seconds(1);

    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_tx)
        .await
        .expect("初回起動が成功すること");
    assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(slot_mk));
    let mut ws_cont = TickWatchState::new(
        &ctx.state,
        ctx.is_resumed_existing_season,
        ctx.init_last_tick_hour,
        ctx.init_last_tick_minute,
        t_watch,
    );
    assert_eq!(
        ws_cont.effective_min_catchup(&ctx.state),
        Some(slot_mk),
        "監視開始時刻で TX 確定済みの補完下限を上書きしてはいけません"
    );
    let (cand_cont, _) = ws_cont.select_tick_candidate(&ctx.state, t_watch).await;
    assert_eq!(
        cand_cont.map(|(_, mk, _, _)| mk),
        Some(slot_mk),
        "連続稼働では境界直後の正当なスロットが候補選定されること"
    );
    ctx.state.pool.close().await;
    drop(ctx);

    let ctx_restarted = bootstrap_server_with_clock(cfg, move || t_watch)
        .await
        .expect("即再起動が成功すること");
    let mut ws_restarted = TickWatchState::new(
        &ctx_restarted.state,
        ctx_restarted.is_resumed_existing_season,
        ctx_restarted.init_last_tick_hour,
        ctx_restarted.init_last_tick_minute,
        t_watch,
    );
    assert_eq!(ws_restarted.effective_min_catchup(&ctx_restarted.state), Some(slot_mk));
    let (cand_restarted, _) = ws_restarted
        .select_tick_candidate(&ctx_restarted.state, t_watch)
        .await;
    assert_eq!(
        cand_restarted.map(|(_, mk, _, _)| mk),
        Some(slot_mk),
        "即再起動でも連続稼働と同一のスロットが候補選定されること"
    );
    ctx_restarted.state.pool.close().await;
    drop(ctx_restarted);
    let _ = std::fs::remove_dir_all(&temp_dir);

    // 2. 初回起動TXで Preparation を保存した直後に時計が開幕時刻（Active）へ進んでも、
    //    永続化済み印は実際に保存した Preparation のままになり、後続の Active 遷移が別途永続化されること
    let (temp_dir2, cfg2) = temp_bootstrap_config("clock_boundary_phase");
    let t_prep = cycle_start - chrono::Duration::seconds(1);
    let t_active = cycle_start + chrono::Duration::seconds(1);
    let call_count = Arc::new(AtomicUsize::new(0));
    let cc = Arc::clone(&call_count);
    let ctx_p = bootstrap_server_with_clock(cfg2, move || {
        // 1回目(wall_cycle_id)・2回目(init_now)は Preparation、3回目以降は Active を返す
        if cc.fetch_add(1, Ordering::AcqRel) < 2 {
            t_prep
        } else {
            t_active
        }
    })
    .await
    .expect("フェーズ境界跨ぎの初回起動が成功すること");
    let sid = ctx_p.state.current_season_id();
    assert!(ctx_p.state.is_phase_already_synced(sid, SeasonPhase::Preparation));
    assert!(
        !ctx_p.state.is_phase_already_synced(sid, SeasonPhase::Active),
        "TXで保存していない後続フェーズを永続化済みに進めてはいけません"
    );
    assert!(
        ctx_p.state.sync_phase_transition_if_needed(t_active).await,
        "開幕遷移が別途永続化されること"
    );
    assert!(ctx_p.state.is_phase_already_synced(sid, SeasonPhase::Active));
    let active_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND summary = 'フェーズ移行 → 開催'",
    )
    .bind(sid)
    .fetch_one(&ctx_p.state.pool)
    .await
    .unwrap();
    assert_eq!(active_logs, 1);

    ctx_p.state.pool.close().await;
    drop(ctx_p);
    let _ = std::fs::remove_dir_all(&temp_dir2);
}

async fn regeneration_state() -> crate::state::AppState {
    crate::state::AppState::new(
        super::test_config_with_origins(vec![]),
        db::init_memory_db().await.unwrap(),
        crate::board::Board::from_terrain(50, 50, &[1; 2500]),
        crate::map_gen::MapGenParams::default_with_seed(1),
        1,
    )
}

#[tokio::test]
async fn regeneration_crossing_opening_keeps_unsaved_phase_transition_pending() {
    let state = regeneration_state().await;
    let params = state.current_map_params().with_seed(2);
    let opening = season::cycle_start_utc(1, state.current_schedule());
    let reset = opening - chrono::Duration::seconds(1);
    let clock = std::cell::Cell::new(reset);
    let mut events = state.broadcast_tx.subscribe();
    state
        .regenerate_map_with_clock(params, false, || clock.replace(opening))
        .await
        .unwrap();

    // 再生成の保存後に開幕しても、未保存の遷移は監視処理で一度だけ記録する。
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:preparation"),
    );
    assert!(state.is_phase_already_synced(1, SeasonPhase::Preparation));
    let frame = events.try_recv().unwrap();
    let event: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
    assert_eq!(event["type"], "map_regenerated");
    assert_eq!(event["phase"], "preparation");
    assert!(state.sync_phase_transition_if_needed(opening).await);
    assert!(!state.sync_phase_transition_if_needed(opening).await);
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:active"),
    );
    let logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs, 1);
}

#[tokio::test]
async fn regeneration_after_early_freeze_runs_end_boundary_once() {
    let state = regeneration_state().await;
    let params = state.current_map_params().with_seed(2);
    let end = season::cycle_end_utc(1, state.current_schedule());
    let reset = end - chrono::Duration::seconds(1);
    state.auto_frozen_season_id.store(1, Ordering::Release);
    state.record_synced_phase(1, SeasonPhase::Frozen);
    let mut watch = TickWatchState::new(&state, false, None, None, reset);
    watch.boundary_tracker.commit_phase(SeasonPhase::Frozen, false);

    // 監視側が再生成後の開催を観測する前に、自然終了時刻に達する。
    assert!(watch.select_tick_candidate(&state, reset).await.0.is_none());
    state
        .regenerate_map_with_clock(params, false, || reset)
        .await
        .unwrap();
    assert_eq!(state.phase_at(reset), SeasonPhase::Active);
    assert!(watch.has_unselected_natural_end_boundary(&state, end));
    let (slot, minute, hour, boundary) = watch
        .select_tick_candidate(&state, end)
        .await
        .0
        .expect("再生成直後の終了枠が選ばれること");
    assert!(boundary);
    assert_eq!(slot, end);
    let tick = state
        .execute_scheduled_tick_for_slot(boundary, minute, hour, slot, end)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tick.tick_number, 1);
    watch.record_tick_succeeded(&state, minute, hour).await;
    assert!(watch.select_tick_candidate(&state, end).await.0.is_none());
    assert_eq!(
        db::load_setting(&state.pool, "last_synced_phase").await.as_deref(),
        Some("1:frozen"),
    );
}

#[tokio::test]
async fn fresh_boot_before_end_boundary_runs_end_tick_once_continuously_and_after_reopen() {
    let default_schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let cycle_id = 2i64;
    let end_dt = season::cycle_end_utc(cycle_id, default_schedule);
    let end_mk = end_dt.timestamp() / 60;
    let t_before_end = end_dt - chrono::Duration::seconds(1);
    let t_after_end = end_dt + chrono::Duration::seconds(1);

    let mut results = Vec::new();
    for (label, reopen_before_watch) in [("continuous", false), ("reopen", true)] {
        let (temp_dir, cfg) = temp_bootstrap_config(&format!("fresh_end_boundary_{label}"));
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_before_end)
            .await
            .expect("終了直前の初回起動が成功すること");
        assert!(!ctx.is_resumed_existing_season);
        assert_eq!(*ctx.state.tick_catchup_min_minute.read(), Some(end_mk));

        let ctx_watch = if reopen_before_watch {
            ctx.state.pool.close().await;
            drop(ctx);
            bootstrap_server_with_clock(cfg.clone(), move || t_after_end)
                .await
                .expect("終了直後のDB再オープン起動が成功すること")
        } else {
            ctx
        };
        let sid = ctx_watch.state.current_season_id();
        let mut ws = TickWatchState::new(
            &ctx_watch.state,
            ctx_watch.is_resumed_existing_season,
            ctx_watch.init_last_tick_hour,
            ctx_watch.init_last_tick_minute,
            t_after_end,
        );

        // 監視候補選定 -> 実行 -> 成功記録まで一気通貫で検証
        let (cand1, _) = ws.select_tick_candidate(&ctx_watch.state, t_after_end).await;
        let (slot_dt, slot_mk, hour_key, is_boundary) =
            cand1.expect("初回起動直後の終了境界Tickが候補選定されるべきです");
        assert!(is_boundary);
        assert_eq!(slot_mk, end_mk);

        let exec1 = ctx_watch
            .state
            .execute_scheduled_tick_for_slot_with_clock(
                is_boundary,
                slot_mk,
                hour_key,
                slot_dt,
                move || t_after_end,
            )
            .await
            .unwrap();
        assert!(exec1.is_some(), "{label}: 終了境界Tickが1回実行されること");
        ws.record_tick_succeeded(&ctx_watch.state, slot_mk, hour_key)
            .await;

        // 2回目は候補選定も直接実行も抑止されること
        let (cand2, _) = ws
            .select_tick_candidate(&ctx_watch.state, t_after_end + chrono::Duration::seconds(1))
            .await;
        assert!(cand2.is_none(), "{label}: 同じ終了境界Tickが2回候補選定されてはいけません");
        let exec2 = ctx_watch
            .state
            .execute_scheduled_tick_for_slot_with_clock(
                true,
                end_mk,
                hour_key,
                slot_dt,
                move || t_after_end + chrono::Duration::seconds(2),
            )
            .await
            .unwrap();
        assert!(exec2.is_none(), "{label}: 同じ終了境界Tickが2回実行されてはいけません");

        // 保存済みフェーズと移行ログを収集して連続稼働・再オープン間で一致を比較する
        let saved_phase = db::load_setting_strict(&ctx_watch.state.pool, "last_synced_phase")
            .await
            .unwrap();
        let freeze_logs: Vec<String> = sqlx::query_scalar(
            "SELECT summary FROM player_logs WHERE season_id = ? AND category = 'system' AND summary LIKE '%凍結フェーズへ移行%' ORDER BY id ASC",
        )
        .bind(sid)
        .fetch_all(&ctx_watch.state.pool)
        .await
        .unwrap();
        assert_eq!(saved_phase.as_deref(), Some("1:frozen"));
        assert_eq!(freeze_logs.len(), 1, "{label}: 凍結移行ログが1件だけ記録されること");
        results.push((saved_phase, freeze_logs));

        ctx_watch.state.pool.close().await;
        drop(ctx_watch);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
    assert_eq!(
        results[0], results[1],
        "連続稼働とDB再オープンで保存フェーズ・移行ログが完全一致すること"
    );
}
#[tokio::test]
async fn unrelated_rules_save_and_auto_respec_before_custom_limit_final_tick_run_final_tick_once() {
    use chrono::TimeZone;

    // カスタム上限の最終Tickが未処理の間に、上限・日程を変えないルール保存や自動モード再指定が挟まっても
    // 先に自動凍結を確定せず、盤面の最終処理と凍結が定期Tickで一度だけ確定することを検証する。
    for (use_auto_respec, op_name) in [
        (false, "unrelated_rules_save"),
        (true, "auto_mode_respec"),
    ] {
        let (temp_dir, cfg) = temp_bootstrap_config(&format!(
            "custom_limit_final_tick_{}",
            op_name
        ));
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let season_id = ctx.state.current_season_id();
        let cycle_id = ctx.state.current_cycle_id();
        let schedule = ctx.state.current_schedule();
        let mut custom_rules = ctx.state.current_game_rules();
        let tick_interval = custom_rules.tick_interval_minutes.max(1) as i64;
        let anchor = ctx.state.refill_anchor_utc(schedule);
        let t_setup = anchor + chrono::Duration::minutes(tick_interval * 2 + 1);
        let cur_ticks = ctx.state.actual_tick_number_at(t_setup);
        let custom_max_ticks = cur_ticks + 1;
        assert!(
            custom_max_ticks < schedule.max_ticks(cycle_id),
            "{}: カスタム上限は暦上の最大Tick未満である必要があります",
            op_name
        );

        custom_rules.max_ticks = custom_max_ticks;
        crate::api::apply_rules_config_change_with_clock(&ctx.state, custom_rules, move || t_setup)
            .await
            .unwrap();
        assert_eq!(ctx.state.phase_at(t_setup), SeasonPhase::Active);
        assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);

        let final_slot_dt =
            anchor + chrono::Duration::minutes(custom_max_ticks as i64 * tick_interval);
        let final_slot_mk = final_slot_dt.timestamp() / 60;
        assert_eq!(
            ctx.state.actual_tick_number_at(final_slot_dt),
            custom_max_ticks
        );
        assert_eq!(
            crate::season::compute_phase_jst_for_cycle(final_slot_dt, cycle_id, schedule),
            SeasonPhase::Active,
            "{}: カスタム上限の最終Tickは自然開催帯内である必要があります",
            op_name
        );

        // 最終Tickで同化が進む領土セルを1マス配置し、盤面の最終処理が1回だけ走ることを確認する
        let (core_x, core_y, target_x, target_y) = {
            let mut board = ctx.state.board.write();
            let mut pair = None;
            'outer: for y in 1..(board.height - 1) {
                for x in 1..(board.width - 2) {
                    let i0 = board.idx(x, y);
                    let i1 = board.idx(x + 1, y);
                    if board.cells[i0].is_land() && board.cells[i1].is_land() {
                        pair = Some((x, y, x + 1, y));
                        break 'outer;
                    }
                }
            }
            let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
            let i0 = board.idx(cx, cy);
            let i1 = board.idx(tx, ty);
            board.cells[i0].faction_id = 1;
            board.cells[i0].color_id = 1;
            board.cells[i0].layers = 1;
            board.cells[i0].set_core(true);
            board.cells[i0].set_assimilation_ticks(0);
            board.cells[i1].faction_id = 1;
            board.cells[i1].color_id = 1;
            board.cells[i1].layers = 1;
            board.cells[i1].set_core(false);
            board.cells[i1].set_assimilation_ticks(0);
            board.mark_chunk_dirty(cx, cy);
            board.mark_chunk_dirty(tx, ty);
            (cx, cy, tx, ty)
        };
        let now_str = t_init.to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'FinalTickTest', 1, 1, 2, 1, 0, 1, ?)",
        )
        .bind(season_id)
        .bind(&now_str)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
        let payloads = {
            let board = ctx.state.board.write();
            let dirty = board.take_dirty_chunks();
            dirty
                .into_iter()
                .map(|cid| (cid, board.extract_chunk_bytes(cid)))
                .collect::<Vec<_>>()
        };
        {
            let mut tx = crate::db::begin_immediate(&ctx.state.pool).await.unwrap();
            crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(core_x, core_y)].faction_id,
            1
        );

        let t_intervening = final_slot_dt + chrono::Duration::seconds(5);
        let t_watch = final_slot_dt + chrono::Duration::seconds(10);
        let t_second = final_slot_dt + chrono::Duration::seconds(20);

        let mut watch_state = TickWatchState::new(
            &ctx.state,
            ctx.is_resumed_existing_season,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_setup,
        );
        let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);

        // カスタム上限の最終Tickが未処理の間に、無関係なルール保存または自動モード再指定を挟む
        if use_auto_respec {
            let phase = crate::api::apply_phase_override_change_with_clock(
                &ctx.state,
                None,
                move || t_intervening,
            )
            .await
            .unwrap();
            assert_eq!(
                phase,
                SeasonPhase::Active,
                "{}: 未処理の最終Tickより前に凍結を確定してはいけません",
                op_name
            );
        } else {
            let mut unrelated = ctx.state.current_game_rules();
            unrelated.recolor_penalty_window_minutes =
                if unrelated.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
            crate::api::apply_rules_config_change_with_clock(
                &ctx.state,
                unrelated,
                move || t_intervening,
            )
            .await
            .unwrap();
        }

        // 先に凍結が確定していないこと
        assert_eq!(
            ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
            0,
            "{}: 最終Tick実行前に auto_frozen_season_id が立ってはいけません",
            op_name
        );
        assert_eq!(
            crate::db::load_setting(&ctx.state.pool, "auto_frozen_season_id")
                .await
                .as_deref(),
            Some("0"),
            "{}: 最終Tick実行前に DB の auto_frozen_season_id が立ってはいけません",
            op_name
        );
        assert_eq!(ctx.state.phase_at(t_intervening), SeasonPhase::Active);
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            0
        );

        // 監視ループがカスタム上限の最終Tickを選定・実行し、盤面処理と凍結が一度だけ確定すること
        let (cand1, _) = watch_state.select_tick_candidate(&ctx.state, t_watch).await;
        let (slot_dt, slot_mk, hour_key, is_boundary) = cand1.unwrap_or_else(|| {
            panic!("{}: カスタム上限の最終Tickが候補選定されるべきです", op_name)
        });
        assert!(!is_boundary);
        assert_eq!(slot_mk, final_slot_mk);

        let exec1 = ctx
            .state
            .execute_scheduled_tick_for_slot(is_boundary, slot_mk, hour_key, slot_dt, t_watch)
            .await
            .unwrap()
            .unwrap_or_else(|| {
                panic!("{}: カスタム上限の最終Tickが1回実行されるべきです", op_name)
            });
        assert_eq!(exec1.tick_number, custom_max_ticks);
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            1,
            "{}: 最終Tickの盤面処理が適用されるべきです",
            op_name
        );
        assert_eq!(
            ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
            season_id,
            "{}: 最終Tickの完了で自動凍結が確定するべきです",
            op_name
        );
        assert_eq!(
            crate::db::load_setting(&ctx.state.pool, "auto_frozen_season_id")
                .await
                .as_deref(),
            Some(season_id.to_string().as_str())
        );
        assert_eq!(ctx.state.phase_at(t_watch), SeasonPhase::Frozen);

        watch_state
            .record_tick_succeeded(&ctx.state, slot_mk, hour_key)
            .await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, false);

        // 2回目は候補選定も直接実行も行われないこと
        let (cand2, _) = watch_state
            .select_tick_candidate(&ctx.state, t_second)
            .await;
        assert!(
            cand2.is_none(),
            "{}: カスタム上限の最終Tickが2回候補選定されてはいけません",
            op_name
        );
        assert!(
            ctx.state
                .execute_scheduled_tick_for_slot(false, final_slot_mk, hour_key, slot_dt, t_second)
                .await
                .unwrap()
                .is_none(),
            "{}: カスタム上限の最終Tickが2回直接実行されてはいけません",
            op_name
        );
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            1
        );

        // 再起動後も凍結済み状態が維持され、最終Tickが再実行されないこと
        ctx.state.pool.close().await;
        drop(ctx);
        let ctx_after = bootstrap_server_with_clock(cfg, move || t_second)
            .await
            .expect("最終Tick後の再起動が成功すること");
        assert_eq!(
            ctx_after.state.auto_frozen_season_id.load(Ordering::Acquire),
            season_id
        );
        assert_eq!(ctx_after.state.phase_at(t_second), SeasonPhase::Frozen);
        assert_eq!(ctx_after.init_last_tick_minute, Some(final_slot_mk));
        assert_eq!(
            ctx_after.state.board.read().cells[ctx_after.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            1
        );
        let mut ws_after = TickWatchState::new(
            &ctx_after.state,
            ctx_after.is_resumed_existing_season,
            ctx_after.init_last_tick_hour,
            ctx_after.init_last_tick_minute,
            t_second,
        );
        let (cand_after, _) = ws_after
            .select_tick_candidate(&ctx_after.state, t_second)
            .await;
        assert!(cand_after.is_none());
        assert!(
            ctx_after
                .state
                .execute_scheduled_tick_for_slot(false, final_slot_mk, hour_key, slot_dt, t_second)
                .await
                .unwrap()
                .is_none()
        );

        ctx_after.state.pool.close().await;
        drop(ctx_after);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn unrelated_rules_save_and_auto_respec_respect_custom_limit_final_tick_catchup_grace() {
    use chrono::{TimeZone, Timelike};

    // 60分間隔のカスタム上限最終枠について:
    // - 補完猶予内 (+10分) の無関係ルール保存 / 自動モード再指定では凍結を定期Tickへ委ね、最終Tickが1回だけ実行されて凍結する。
    // - 補完猶予超過 (+11分) の同操作では補完不能なため即座に凍結を確定し、次の60分枠まで開催が延びない。
    for (use_auto_respec, op_name) in [
        (false, "unrelated_rules_save"),
        (true, "auto_mode_respec"),
    ] {
        for within_grace in [true, false] {
            let case_name = if within_grace {
                format!("{}_10m_within_grace", op_name)
            } else {
                format!("{}_11m_past_grace", op_name)
            };
            let (temp_dir, cfg) =
                temp_bootstrap_config(&format!("custom_limit_grace_{}", case_name));
            let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
            let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
                .await
                .expect("初回起動が成功すること");

            let season_id = ctx.state.current_season_id();
            let cycle_id = ctx.state.current_cycle_id();
            let mut custom_rules = ctx.state.current_game_rules();
            custom_rules.tick_interval_minutes = 60;
            custom_rules.max_ticks = 3;
            let schedule = crate::season::SeasonSchedule::from_rules(custom_rules);
            let anchor = ctx.state.refill_anchor_utc(schedule);
            let t_setup = anchor + chrono::Duration::minutes(121); // Tick 2（2時間1分後）
            assert!(
                custom_rules.max_ticks < schedule.max_ticks(cycle_id),
                "{}: カスタム上限は暦上の最大Tick未満である必要があります",
                case_name
            );
            crate::api::apply_rules_config_change_with_clock(
                &ctx.state,
                custom_rules,
                move || t_setup,
            )
            .await
            .unwrap();
            assert_eq!(ctx.state.phase_at(t_setup), SeasonPhase::Active);
            assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);
            assert_eq!(ctx.state.actual_tick_number_at(t_setup), 2);

            let final_slot_dt = anchor + chrono::Duration::hours(3);
            let final_slot_mk = final_slot_dt.timestamp() / 60;
            let next_slot_dt = anchor + chrono::Duration::hours(4);
            let next_slot_mk = next_slot_dt.timestamp() / 60;
            assert_eq!(ctx.state.actual_tick_number_at(final_slot_dt), 3);

            let (_core_x, _core_y, target_x, target_y) = {
                let mut board = ctx.state.board.write();
                let mut pair = None;
                'outer: for y in 1..(board.height - 1) {
                    for x in 1..(board.width - 2) {
                        let i0 = board.idx(x, y);
                        let i1 = board.idx(x + 1, y);
                        if board.cells[i0].is_land() && board.cells[i1].is_land() {
                            pair = Some((x, y, x + 1, y));
                            break 'outer;
                        }
                    }
                }
                let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
                let i0 = board.idx(cx, cy);
                let i1 = board.idx(tx, ty);
                board.cells[i0].faction_id = 1;
                board.cells[i0].color_id = 1;
                board.cells[i0].layers = 1;
                board.cells[i0].set_core(true);
                board.cells[i0].set_assimilation_ticks(0);
                board.cells[i1].faction_id = 1;
                board.cells[i1].color_id = 1;
                board.cells[i1].layers = 1;
                board.cells[i1].set_core(false);
                board.cells[i1].set_assimilation_ticks(0);
                board.mark_chunk_dirty(cx, cy);
                board.mark_chunk_dirty(tx, ty);
                (cx, cy, tx, ty)
            };
            let now_str = t_setup.to_rfc3339();
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'GraceTest', 1, 1, 2, 1, 0, 1, ?)",
            )
            .bind(season_id)
            .bind(&now_str)
            .execute(&ctx.state.pool)
            .await
            .unwrap();
            let payloads = {
                let board = ctx.state.board.write();
                board
                    .take_dirty_chunks()
                    .into_iter()
                    .map(|cid| (cid, board.extract_chunk_bytes(cid)))
                    .collect::<Vec<_>>()
            };
            {
                let mut tx = crate::db::begin_immediate(&ctx.state.pool).await.unwrap();
                crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }

            let mut watch_state = TickWatchState::new(
                &ctx.state,
                ctx.is_resumed_existing_season,
                ctx.init_last_tick_hour,
                ctx.init_last_tick_minute,
                t_setup,
            );
            let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
            watch_state
                .boundary_tracker
                .commit_phase(SeasonPhase::Active, true);

            let lag_minutes = if within_grace {
                crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES
            } else {
                crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES + 1
            };
            let t_intervening = final_slot_dt + chrono::Duration::minutes(lag_minutes);

            if use_auto_respec {
                let phase = crate::api::apply_phase_override_change_with_clock(
                    &ctx.state,
                    None,
                    move || t_intervening,
                )
                .await
                .unwrap();
                let expected_phase = if within_grace {
                    SeasonPhase::Active
                } else {
                    SeasonPhase::Frozen
                };
                assert_eq!(
                    phase, expected_phase,
                    "{}: 管理操作直後のフェーズが期待値と一致するべきです",
                    case_name
                );
            } else {
                let mut unrelated = ctx.state.current_game_rules();
                unrelated.recolor_penalty_window_minutes =
                    if unrelated.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
                crate::api::apply_rules_config_change_with_clock(
                    &ctx.state,
                    unrelated,
                    move || t_intervening,
                )
                .await
                .unwrap();
            }

            if within_grace {
                // 10分後（補完猶予内）は先に凍結確定せず、定期Tickが1回だけ走って盤面処理と凍結を確定する
                assert_eq!(
                    ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
                    0,
                    "{}: 補完猶予内は先に自動凍結してはいけません",
                    case_name
                );
                assert_eq!(ctx.state.phase_at(t_intervening), SeasonPhase::Active);

                let t_watch = t_intervening + chrono::Duration::seconds(10);
                let (cand1, _) = watch_state.select_tick_candidate(&ctx.state, t_watch).await;
                let (slot_dt, slot_mk, hour_key, is_boundary) = cand1.unwrap_or_else(|| {
                    panic!("{}: 10分後は最終枠が候補選定されるべきです", case_name)
                });
                assert!(!is_boundary);
                assert_eq!(slot_mk, final_slot_mk);

                let exec1 = ctx
                    .state
                    .execute_scheduled_tick_for_slot(
                        is_boundary,
                        slot_mk,
                        hour_key,
                        slot_dt,
                        t_watch,
                    )
                    .await
                    .unwrap()
                    .unwrap_or_else(|| {
                        panic!("{}: 10分後は最終枠が1回実行されるべきです", case_name)
                    });
                assert_eq!(exec1.tick_number, 3);
                assert_eq!(
                    ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                        .assimilation_ticks(),
                    1
                );
                assert_eq!(
                    ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
                    season_id
                );
                assert_eq!(ctx.state.phase_at(t_watch), SeasonPhase::Frozen);

                watch_state
                    .record_tick_succeeded(&ctx.state, slot_mk, hour_key)
                    .await;
                watch_state
                    .boundary_tracker
                    .commit_phase(SeasonPhase::Frozen, false);

                // 2回目および次枠では実行されないこと
                let (cand2, _) = watch_state
                    .select_tick_candidate(&ctx.state, next_slot_dt)
                    .await;
                assert!(cand2.is_none());
                assert!(
                    ctx.state
                        .execute_scheduled_tick_for_slot(
                            false,
                            next_slot_mk,
                            Some((next_slot_dt.timestamp() / 3600, next_slot_dt.hour())),
                            next_slot_dt,
                            next_slot_dt,
                        )
                        .await
                        .unwrap()
                        .is_none()
                );
                assert_eq!(
                    ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                        .assimilation_ticks(),
                    1
                );
            } else {
                // 11分後（補完猶予超過）は管理操作で即座に凍結確定し、次の60分枠まで開催が延びない
                assert_eq!(
                    ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
                    season_id,
                    "{}: 補完猶予超過後は管理操作で凍結が確定するべきです",
                    case_name
                );
                assert_eq!(
                    crate::db::load_setting(&ctx.state.pool, "auto_frozen_season_id")
                        .await
                        .as_deref(),
                    Some(season_id.to_string().as_str())
                );
                assert_eq!(ctx.state.phase_at(t_intervening), SeasonPhase::Frozen);
                assert_eq!(ctx.state.phase_at(next_slot_dt), SeasonPhase::Frozen);

                let (cand_past, _) = watch_state
                    .select_tick_candidate(&ctx.state, t_intervening)
                    .await;
                assert!(cand_past.is_none());
                let (cand_next, _) = watch_state
                    .select_tick_candidate(&ctx.state, next_slot_dt)
                    .await;
                assert!(
                    cand_next.is_none(),
                    "{}: 凍結確定後に次の60分枠が候補選定されてはいけません",
                    case_name
                );
                assert!(
                    ctx.state
                        .execute_scheduled_tick_for_slot(
                            false,
                            next_slot_mk,
                            Some((next_slot_dt.timestamp() / 3600, next_slot_dt.hour())),
                            next_slot_dt,
                            next_slot_dt,
                        )
                        .await
                        .unwrap()
                        .is_none()
                );

                // 再起動後も凍結済みが維持され、次枠まで開催が延びないこと
                ctx.state.pool.close().await;
                drop(ctx);
                let ctx_after = bootstrap_server_with_clock(cfg, move || next_slot_dt)
                    .await
                    .expect("凍結確定後の再起動が成功すること");
                assert_eq!(
                    ctx_after.state.auto_frozen_season_id.load(Ordering::Acquire),
                    season_id
                );
                assert_eq!(ctx_after.state.phase_at(next_slot_dt), SeasonPhase::Frozen);
                let mut ws_after = TickWatchState::new(
                    &ctx_after.state,
                    ctx_after.is_resumed_existing_season,
                    ctx_after.init_last_tick_hour,
                    ctx_after.init_last_tick_minute,
                    next_slot_dt,
                );
                let (cand_after, _) = ws_after
                    .select_tick_candidate(&ctx_after.state, next_slot_dt)
                    .await;
                assert!(cand_after.is_none());
                ctx_after.state.pool.close().await;
                drop(ctx_after);
                let _ = std::fs::remove_dir_all(&temp_dir);
                continue;
            }

            ctx.state.pool.close().await;
            drop(ctx);
            let _ = std::fs::remove_dir_all(&temp_dir);
        }
    }
}
#[tokio::test]
async fn deferred_custom_limit_freeze_finalizes_on_first_watch_after_grace_expires() {
    use chrono::{TimeZone, Timelike};

    // 60分間隔のカスタム上限最終枠+10分に無関係なルール保存または自動モード再指定で凍結を定期Tickへ委ねた後、
    // 定期処理の初回確認が+11分（補完猶予超過後）になっても、追加の管理操作も次の定期枠も待たずに
    // 盤面を進めず凍結が確定することを検証する。
    for (use_auto_respec, op_name) in [
        (false, "unrelated_rules_save"),
        (true, "auto_mode_respec"),
    ] {
        let (temp_dir, cfg) = temp_bootstrap_config(&format!(
            "deferred_freeze_grace_expired_{}",
            op_name
        ));
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let season_id = ctx.state.current_season_id();
        let cycle_id = ctx.state.current_cycle_id();
        let mut custom_rules = ctx.state.current_game_rules();
        custom_rules.tick_interval_minutes = 60;
        custom_rules.max_ticks = 3;
        let schedule = crate::season::SeasonSchedule::from_rules(custom_rules);
        let anchor = ctx.state.refill_anchor_utc(schedule);
        let t_setup = anchor + chrono::Duration::minutes(121);
        assert!(custom_rules.max_ticks < schedule.max_ticks(cycle_id));

        crate::api::apply_rules_config_change_with_clock(&ctx.state, custom_rules, move || t_setup)
            .await
            .unwrap();
        assert_eq!(ctx.state.phase_at(t_setup), SeasonPhase::Active);
        assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);

        let final_slot_dt = anchor + chrono::Duration::hours(3);
        let next_slot_dt = anchor + chrono::Duration::hours(4);
        let next_slot_mk = next_slot_dt.timestamp() / 60;
        let t_admin_10m =
            final_slot_dt + chrono::Duration::minutes(crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES);
        let t_watch_11m = final_slot_dt
            + chrono::Duration::minutes(crate::season::SCHEDULE_CATCHUP_GRACE_MINUTES + 1);

        // 盤面処理が走らないことを確認するため、同化待ち領土セルを配置しておく
        let (_core_x, _core_y, target_x, target_y) = {
            let mut board = ctx.state.board.write();
            let mut pair = None;
            'outer: for y in 1..(board.height - 1) {
                for x in 1..(board.width - 2) {
                    let i0 = board.idx(x, y);
                    let i1 = board.idx(x + 1, y);
                    if board.cells[i0].is_land() && board.cells[i1].is_land() {
                        pair = Some((x, y, x + 1, y));
                        break 'outer;
                    }
                }
            }
            let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
            let i0 = board.idx(cx, cy);
            let i1 = board.idx(tx, ty);
            board.cells[i0].faction_id = 1;
            board.cells[i0].color_id = 1;
            board.cells[i0].layers = 1;
            board.cells[i0].set_core(true);
            board.cells[i0].set_assimilation_ticks(0);
            board.cells[i1].faction_id = 1;
            board.cells[i1].color_id = 1;
            board.cells[i1].layers = 1;
            board.cells[i1].set_core(false);
            board.cells[i1].set_assimilation_ticks(0);
            board.mark_chunk_dirty(cx, cy);
            board.mark_chunk_dirty(tx, ty);
            (cx, cy, tx, ty)
        };
        let now_str = t_setup.to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'DeferredExpired', 1, 1, 2, 1, 0, 1, ?)",
        )
        .bind(season_id)
        .bind(&now_str)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
        let payloads = {
            let board = ctx.state.board.write();
            board
                .take_dirty_chunks()
                .into_iter()
                .map(|cid| (cid, board.extract_chunk_bytes(cid)))
                .collect::<Vec<_>>()
        };
        {
            let mut tx = crate::db::begin_immediate(&ctx.state.pool).await.unwrap();
            crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }

        let mut watch_state = TickWatchState::new(
            &ctx.state,
            ctx.is_resumed_existing_season,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_setup,
        );
        let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);

        // 1. 最終枠+10分（補完猶予内）に管理操作が走り、凍結を定期Tickへ委ねる
        if use_auto_respec {
            let phase = crate::api::apply_phase_override_change_with_clock(
                &ctx.state,
                None,
                move || t_admin_10m,
            )
            .await
            .unwrap();
            assert_eq!(phase, SeasonPhase::Active);
        } else {
            let mut unrelated = ctx.state.current_game_rules();
            unrelated.recolor_penalty_window_minutes =
                if unrelated.recolor_penalty_window_minutes == 5 { 6 } else { 5 };
            crate::api::apply_rules_config_change_with_clock(
                &ctx.state,
                unrelated,
                move || t_admin_10m,
            )
            .await
            .unwrap();
        }
        assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);
        assert_eq!(ctx.state.phase_at(t_admin_10m), SeasonPhase::Active);

        // 猶予内（+10分）では補完不能凍結は発火せず、定期Tickへ委ねたままであること
        assert!(
            !watch_state
                .finalize_expired_custom_limit_if_needed(&ctx.state, t_admin_10m)
                .await
                .unwrap(),
            "{}: +10分時点ではまだ補完可能なため、盤面なしの凍結確定は走らないべきです",
            op_name
        );
        assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);

        // 2. 定期処理の初回確認が+11分（補完猶予超過後）になった場合:
        //    候補選定は None だが、定期処理が追加の管理操作も次枠も待たず盤面を進めずに凍結を確定する
        let (cand_11m, _) = watch_state
            .select_tick_candidate(&ctx.state, t_watch_11m)
            .await;
        assert!(cand_11m.is_none());
        assert!(
            watch_state
                .finalize_expired_custom_limit_if_needed(&ctx.state, t_watch_11m)
                .await
                .unwrap(),
            "{}: +11分の定期確認で即座に凍結が確定するべきです",
            op_name
        );
        assert_eq!(
            ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
            season_id
        );
        assert_eq!(
            crate::db::load_setting(&ctx.state.pool, "auto_frozen_season_id")
                .await
                .as_deref(),
            Some(season_id.to_string().as_str())
        );
        assert_eq!(ctx.state.phase_at(t_watch_11m), SeasonPhase::Frozen);
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            0,
            "{}: 補完不能時の凍結確定では盤面処理を進めてはいけません",
            op_name
        );

        // 2回目の呼び出しは冪等で何もせず、次の60分枠でも候補選定・実行されないこと
        assert!(
            !watch_state
                .finalize_expired_custom_limit_if_needed(&ctx.state, t_watch_11m)
                .await
                .unwrap()
        );
        let (cand_next, _) = watch_state
            .select_tick_candidate(&ctx.state, next_slot_dt)
            .await;
        assert!(cand_next.is_none());
        assert!(
            ctx.state
                .execute_scheduled_tick_for_slot(
                    false,
                    next_slot_mk,
                    Some((next_slot_dt.timestamp() / 3600, next_slot_dt.hour())),
                    next_slot_dt,
                    next_slot_dt,
                )
                .await
                .unwrap()
                .is_none()
        );

        // 再起動後も凍結済み状態が維持され、盤面は進まないこと
        ctx.state.pool.close().await;
        drop(ctx);
        let ctx_after = bootstrap_server_with_clock(cfg, move || next_slot_dt)
            .await
            .expect("凍結確定後の再起動が成功すること");
        assert_eq!(
            ctx_after.state.auto_frozen_season_id.load(Ordering::Acquire),
            season_id
        );
        assert_eq!(ctx_after.state.phase_at(next_slot_dt), SeasonPhase::Frozen);
        assert_eq!(
            ctx_after.state.board.read().cells[ctx_after.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            0
        );
        ctx_after.state.pool.close().await;
        drop(ctx_after);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn expired_custom_limit_never_runs_subsequent_slot_for_5m_or_60m_recovery() {
    use chrono::{TimeZone, Timelike};

    // 1) 5分間隔でカスタム上限最終枠(15分)から+11分後(26分)は、直近の後続枠(25分)で猶予を更新せず、
    //    後続枠を実行せずに凍結を確定する。
    //    また+6分後(21分)のように最終枠の猶予内なら、後続枠(20分)ではなく最終枠(15分)を1回だけ実行して凍結する。
    for (case_name, lag_minutes, expect_board_advance) in [
        ("5m_within_grace_at_plus_6m", 6i64, true),
        ("5m_past_grace_at_plus_11m", 11i64, false),
    ] {
        let (temp_dir, cfg) = temp_bootstrap_config(&format!("custom_limit_{}", case_name));
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let season_id = ctx.state.current_season_id();
        let mut rules = ctx.state.current_game_rules();
        rules.tick_interval_minutes = 5;
        rules.max_ticks = 3;
        let schedule = crate::season::SeasonSchedule::from_rules(rules);
        let anchor = ctx.state.refill_anchor_utc(schedule);
        let t_setup = anchor + chrono::Duration::minutes(11); // Tick 2
        crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_setup)
            .await
            .unwrap();
        assert_eq!(ctx.state.actual_tick_number_at(t_setup), 2);

        let final_slot_dt = anchor + chrono::Duration::minutes(15);
        let final_slot_mk = final_slot_dt.timestamp() / 60;
        let subsequent_slot_dt = anchor + chrono::Duration::minutes(25);
        let subsequent_slot_mk = subsequent_slot_dt.timestamp() / 60;
        let t_check = final_slot_dt + chrono::Duration::minutes(lag_minutes);

        let (_cx, _cy, target_x, target_y) = {
            let mut board = ctx.state.board.write();
            let mut pair = None;
            'outer: for y in 1..(board.height - 1) {
                for x in 1..(board.width - 2) {
                    let i0 = board.idx(x, y);
                    let i1 = board.idx(x + 1, y);
                    if board.cells[i0].is_land() && board.cells[i1].is_land() {
                        pair = Some((x, y, x + 1, y));
                        break 'outer;
                    }
                }
            }
            let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
            let i0 = board.idx(cx, cy);
            let i1 = board.idx(tx, ty);
            board.cells[i0].faction_id = 1;
            board.cells[i0].color_id = 1;
            board.cells[i0].layers = 1;
            board.cells[i0].set_core(true);
            board.cells[i1].faction_id = 1;
            board.cells[i1].color_id = 1;
            board.cells[i1].layers = 1;
            board.cells[i1].set_core(false);
            board.cells[i1].set_assimilation_ticks(0);
            board.mark_chunk_dirty(cx, cy);
            board.mark_chunk_dirty(tx, ty);
            (cx, cy, tx, ty)
        };
        let now_str = t_setup.to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'FiveMinLimit', 1, 1, 2, 1, 0, 1, ?)",
        )
        .bind(season_id)
        .bind(&now_str)
        .execute(&ctx.state.pool)
        .await
        .unwrap();

        let mut watch_state = TickWatchState::new(
            &ctx.state,
            ctx.is_resumed_existing_season,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_setup,
        );
        let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);

        if expect_board_advance {
            // +6分時点(21分)は後続枠(20分)ではなく真の最終枠(15分)が1回だけ選ばれ実行される
            let (cand, _) = watch_state.select_tick_candidate(&ctx.state, t_check).await;
            let (slot_dt, slot_mk, hour_key, is_boundary) =
                cand.expect("猶予内は真の最終枠が候補選定されるべきです");
            assert!(!is_boundary);
            assert_eq!(slot_mk, final_slot_mk);

            // 後続枠(20分)の直接実行は拒否されること
            let wrong_slot = anchor + chrono::Duration::minutes(20);
            assert!(
                ctx.state
                    .execute_scheduled_tick_for_slot(
                        false,
                        wrong_slot.timestamp() / 60,
                        None,
                        wrong_slot,
                        t_check,
                    )
                    .await
                    .unwrap()
                    .is_none()
            );

            let exec = ctx
                .state
                .execute_scheduled_tick_for_slot(false, slot_mk, hour_key, slot_dt, t_check)
                .await
                .unwrap()
                .expect("真の最終枠が1回実行されるべきです");
            assert_eq!(exec.tick_number, 3);
            assert_eq!(
                ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                    .assimilation_ticks(),
                1
            );
            assert_eq!(
                ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
                season_id
            );
        } else {
            // +11分時点(26分)は後続枠(25分)を選ばず、直接実行も拒否し、盤面を進めずに凍結確定する
            let (cand, _) = watch_state.select_tick_candidate(&ctx.state, t_check).await;
            assert!(
                cand.is_none(),
                "{}: 最終枠の猶予切れ後に後続枠(25分)が候補選定されてはいけません",
                case_name
            );
            assert!(
                ctx.state
                    .execute_scheduled_tick_for_slot(
                        false,
                        subsequent_slot_mk,
                        None,
                        subsequent_slot_dt,
                        t_check,
                    )
                    .await
                    .unwrap()
                    .is_none(),
                "{}: 最終枠の猶予切れ後に後続枠(25分)が直接実行されてはいけません",
                case_name
            );
            assert!(
                watch_state
                    .finalize_expired_custom_limit_if_needed(&ctx.state, t_check)
                    .await
                    .unwrap()
            );
            assert_eq!(
                ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
                season_id
            );
            assert_eq!(ctx.state.phase_at(t_check), SeasonPhase::Frozen);
            assert_eq!(
                ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                    .assimilation_ticks(),
                0,
                "{}: 猶予切れ凍結では盤面を進めてはいけません",
                case_name
            );
        }

        ctx.state.pool.close().await;
        drop(ctx);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 2) 60分間隔の次枠(4時間後)到達後に未凍結のまま復帰した場合も、次枠を実行せず盤面を進めずに凍結確定する
    let (temp_dir, cfg) = temp_bootstrap_config("custom_limit_60m_next_slot_recovery");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    let season_id = ctx.state.current_season_id();
    let mut rules = ctx.state.current_game_rules();
    rules.tick_interval_minutes = 60;
    rules.max_ticks = 3;
    let schedule = crate::season::SeasonSchedule::from_rules(rules);
    let anchor = ctx.state.refill_anchor_utc(schedule);
    let t_setup = anchor + chrono::Duration::minutes(121);
    crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_setup)
        .await
        .unwrap();

    let (_cx, _cy, target_x, target_y) = {
        let mut board = ctx.state.board.write();
        let mut pair = None;
        'outer: for y in 1..(board.height - 1) {
            for x in 1..(board.width - 2) {
                let i0 = board.idx(x, y);
                let i1 = board.idx(x + 1, y);
                if board.cells[i0].is_land() && board.cells[i1].is_land() {
                    pair = Some((x, y, x + 1, y));
                    break 'outer;
                }
            }
        }
        let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
        let i0 = board.idx(cx, cy);
        let i1 = board.idx(tx, ty);
        board.cells[i0].faction_id = 1;
        board.cells[i0].color_id = 1;
        board.cells[i0].layers = 1;
        board.cells[i0].set_core(true);
        board.cells[i1].faction_id = 1;
        board.cells[i1].color_id = 1;
        board.cells[i1].layers = 1;
        board.cells[i1].set_core(false);
        board.cells[i1].set_assimilation_ticks(0);
        board.mark_chunk_dirty(cx, cy);
        board.mark_chunk_dirty(tx, ty);
        (cx, cy, tx, ty)
    };
    let now_str = t_setup.to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'NextSlotRecovery', 1, 1, 2, 1, 0, 1, ?)",
    )
    .bind(season_id)
    .bind(&now_str)
    .execute(&ctx.state.pool)
    .await
    .unwrap();
    let payloads = {
        let board = ctx.state.board.write();
        board
            .take_dirty_chunks()
            .into_iter()
            .map(|cid| (cid, board.extract_chunk_bytes(cid)))
            .collect::<Vec<_>>()
    };
    {
        let mut tx = crate::db::begin_immediate(&ctx.state.pool).await.unwrap();
        crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // 未凍結のまま DB を閉じて、次の60分枠 (anchor + 4h) に復帰する
    let t_next_slot = anchor + chrono::Duration::hours(4);
    let next_slot_mk = t_next_slot.timestamp() / 60;
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx_rec = bootstrap_server_with_clock(cfg, move || t_next_slot)
        .await
        .expect("次枠到達後の再起動が成功すること");
    assert_eq!(ctx_rec.state.auto_frozen_season_id.load(Ordering::Acquire), 0);
    let mut ws_rec = TickWatchState::new(
        &ctx_rec.state,
        ctx_rec.is_resumed_existing_season,
        ctx_rec.init_last_tick_hour,
        ctx_rec.init_last_tick_minute,
        t_next_slot,
    );

    let (cand_rec, _) = ws_rec.select_tick_candidate(&ctx_rec.state, t_next_slot).await;
    assert!(
        cand_rec.is_none(),
        "60分間隔の次枠到達後に未凍結のまま復帰しても、次枠が候補選定されてはいけません"
    );
    assert!(
        ctx_rec
            .state
            .execute_scheduled_tick_for_slot(
                false,
                next_slot_mk,
                Some((t_next_slot.timestamp() / 3600, t_next_slot.hour())),
                t_next_slot,
                t_next_slot,
            )
            .await
            .unwrap()
            .is_none(),
        "60分間隔の次枠到達後に次枠が直接実行されてはいけません"
    );
    assert!(
        ws_rec
            .finalize_expired_custom_limit_if_needed(&ctx_rec.state, t_next_slot)
            .await
            .unwrap()
    );
    assert_eq!(
        ctx_rec.state.auto_frozen_season_id.load(Ordering::Acquire),
        season_id
    );
    assert_eq!(ctx_rec.state.phase_at(t_next_slot), SeasonPhase::Frozen);
    assert_eq!(
        ctx_rec.state.board.read().cells[ctx_rec.state.board.read().idx(target_x, target_y)]
            .assimilation_ticks(),
        0,
        "次枠復帰時の凍結確定で盤面を進めてはいけません"
    );

    ctx_rec.state.pool.close().await;
    drop(ctx_rec);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn scheduled_tick_rechecks_grace_after_lock_and_freezes_without_board_advance() {
    use chrono::TimeZone;

    // 注入時計で最終枠+10分59秒に候補を選び、action_mutex 待機中に+11分へ進んだ場合は、
    // 排他取得後の時刻で猶予切れを再判定して盤面を進めず、そのまま凍結が確定することを検証する。
    let (temp_dir, cfg) = temp_bootstrap_config("custom_limit_lock_wait_grace_expiry");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    let season_id = ctx.state.current_season_id();
    let mut rules = ctx.state.current_game_rules();
    rules.tick_interval_minutes = 60;
    rules.max_ticks = 3;
    let schedule = crate::season::SeasonSchedule::from_rules(rules);
    let anchor = ctx.state.refill_anchor_utc(schedule);
    let t_setup = anchor + chrono::Duration::minutes(121);
    crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_setup)
        .await
        .unwrap();

    let final_slot_dt = anchor + chrono::Duration::hours(3);
    let final_slot_mk = final_slot_dt.timestamp() / 60;
    let t_pick = final_slot_dt + chrono::Duration::minutes(10) + chrono::Duration::seconds(59);
    let t_after_lock = final_slot_dt + chrono::Duration::minutes(11);

    let (_cx, _cy, target_x, target_y) = {
        let mut board = ctx.state.board.write();
        let mut pair = None;
        'outer: for y in 1..(board.height - 1) {
            for x in 1..(board.width - 2) {
                let i0 = board.idx(x, y);
                let i1 = board.idx(x + 1, y);
                if board.cells[i0].is_land() && board.cells[i1].is_land() {
                    pair = Some((x, y, x + 1, y));
                    break 'outer;
                }
            }
        }
        let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
        let i0 = board.idx(cx, cy);
        let i1 = board.idx(tx, ty);
        board.cells[i0].faction_id = 1;
        board.cells[i0].color_id = 1;
        board.cells[i0].layers = 1;
        board.cells[i0].set_core(true);
        board.cells[i1].faction_id = 1;
        board.cells[i1].color_id = 1;
        board.cells[i1].layers = 1;
        board.cells[i1].set_core(false);
        board.cells[i1].set_assimilation_ticks(0);
        board.mark_chunk_dirty(cx, cy);
        board.mark_chunk_dirty(tx, ty);
        (cx, cy, tx, ty)
    };
    let now_str = t_setup.to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'LockWaitGrace', 1, 1, 2, 1, 0, 1, ?)",
    )
    .bind(season_id)
    .bind(&now_str)
    .execute(&ctx.state.pool)
    .await
    .unwrap();

    let mut watch_state = TickWatchState::new(
        &ctx.state,
        ctx.is_resumed_existing_season,
        ctx.init_last_tick_hour,
        ctx.init_last_tick_minute,
        t_setup,
    );
    let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
    watch_state
        .boundary_tracker
        .commit_phase(SeasonPhase::Active, true);

    let clock_ts = Arc::new(parking_lot::Mutex::new(t_pick));
    let read_clock = {
        let c = Arc::clone(&clock_ts);
        move || *c.lock()
    };

    // +10分59秒に候補を選定する
    let (cand, _) = watch_state
        .select_tick_candidate(&ctx.state, read_clock())
        .await;
    let (slot_dt, slot_mk, hour_key, is_boundary) =
        cand.expect("+10分59秒では最終枠が候補選定されるべきです");
    assert!(!is_boundary);
    assert_eq!(slot_mk, final_slot_mk);

    // action_mutex を保持した状態で定期Tick実行を開始し、実際に排他待ちへ入り、
    // その時点では実行判定の時計を読んでいないことを確認してから時計を+11分へ進めて排他を解放する
    let action_guard = ctx.state.action_mutex.lock().await;
    let st_exec = Arc::clone(&ctx.state);
    let clock_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let exec_clock = {
        let c = Arc::clone(&clock_ts);
        let calls = Arc::clone(&clock_calls);
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            *c.lock()
        }
    };
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let exec_task = tokio::spawn(async move {
        let _ = entered_tx.send(());
        st_exec
            .execute_scheduled_tick_for_slot_with_clock(
                is_boundary,
                slot_mk,
                hour_key,
                slot_dt,
                exec_clock,
            )
            .await
    });
    entered_rx.await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        !exec_task.is_finished(),
        "action_mutex 保持中は定期Tick実行が待機状態であるべきです"
    );
    assert_eq!(
        clock_calls.load(Ordering::SeqCst),
        0,
        "排他取得前には実行判定の時計を読んでいてはいけません"
    );
    *clock_ts.lock() = t_after_lock;
    drop(action_guard);

    let exec_res = exec_task.await.unwrap().unwrap();
    assert_eq!(
        clock_calls.load(Ordering::SeqCst),
        1,
        "排他取得後に実行判定の時計が1回呼ばれるべきです"
    );
    assert!(
        exec_res.is_none(),
        "排他取得後の時刻(+11分)では猶予切れのため定期Tickを実行してはいけません"
    );
    assert_eq!(
        ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
            .assimilation_ticks(),
        0,
        "猶予切れで中止された定期Tickが盤面を進めてはいけません"
    );

    // 同一イテレーションの補完不能凍結チェックが排他取得後の時刻(+11分)で盤面を進めずに凍結確定すること
    assert!(
        watch_state
            .finalize_expired_custom_limit_if_needed_with_clock(&ctx.state, read_clock)
            .await
            .unwrap()
    );
    assert_eq!(
        ctx.state.auto_frozen_season_id.load(Ordering::Acquire),
        season_id
    );
    assert_eq!(
        crate::db::load_setting(&ctx.state.pool, "auto_frozen_season_id")
            .await
            .as_deref(),
        Some(season_id.to_string().as_str())
    );
    assert_eq!(ctx.state.phase_at(t_after_lock), SeasonPhase::Frozen);
    assert_eq!(
        ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
            .assimilation_ticks(),
        0
    );

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn crossing_natural_end_after_candidate_selection_still_runs_end_tick_once() {
    use chrono::TimeZone;

    // カスタム上限未達の自動開催で、候補選定後に自然終了をまたいだ場合（候補なし / ロック待ち / 通常Tick成功直後）でも、
    // その周回で Frozen を先に同期・記録せず Active 追跡を次周回へ引き継ぎ、自然終了Tickを1回だけ処理することを検証する。
    for case_name in ["no_candidate", "across_lock_wait", "after_active_tick"] {
        let (temp_dir, cfg) = temp_bootstrap_config(&format!(
            "cross_natural_end_{}",
            case_name
        ));
        let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
            .await
            .expect("初回起動が成功すること");

        let season_id = ctx.state.current_season_id();
        let cycle_id = ctx.state.current_cycle_id();
        let mut rules = ctx.state.current_game_rules();
        rules.tick_interval_minutes = 5;
        let schedule = crate::season::SeasonSchedule::from_rules(rules);
        rules.max_ticks = schedule.max_ticks(cycle_id);
        let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
        let end_mk = end_dt.timestamp() / 60;
        let t_setup = end_dt - chrono::Duration::minutes(20);
        crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_setup)
            .await
            .unwrap();

        let (_cx, _cy, target_x, target_y) = {
            let mut board = ctx.state.board.write();
            let mut pair = None;
            'outer: for y in 1..(board.height - 1) {
                for x in 1..(board.width - 2) {
                    let i0 = board.idx(x, y);
                    let i1 = board.idx(x + 1, y);
                    if board.cells[i0].is_land() && board.cells[i1].is_land() {
                        pair = Some((x, y, x + 1, y));
                        break 'outer;
                    }
                }
            }
            let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
            let i0 = board.idx(cx, cy);
            let i1 = board.idx(tx, ty);
            board.cells[i0].faction_id = 1;
            board.cells[i0].color_id = 1;
            board.cells[i0].layers = 1;
            board.cells[i0].set_core(true);
            board.cells[i1].faction_id = 1;
            board.cells[i1].color_id = 1;
            board.cells[i1].layers = 1;
            board.cells[i1].set_core(false);
            board.cells[i1].set_assimilation_ticks(0);
            board.mark_chunk_dirty(cx, cy);
            board.mark_chunk_dirty(tx, ty);
            (cx, cy, tx, ty)
        };
        let now_str = t_setup.to_rfc3339();
        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'CrossNaturalEnd', 1, 1, 2, 1, 0, 1, ?)",
        )
        .bind(season_id)
        .bind(&now_str)
        .execute(&ctx.state.pool)
        .await
        .unwrap();

        let mut watch_state = TickWatchState::new(
            &ctx.state,
            ctx.is_resumed_existing_season,
            ctx.init_last_tick_hour,
            ctx.init_last_tick_minute,
            t_setup,
        );
        let _ = watch_state.select_tick_candidate(&ctx.state, t_setup).await;
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Active, true);

        let t_before_end = end_dt - chrono::Duration::seconds(1);
        let t_at_end = end_dt;
        let t_next_iter = end_dt + chrono::Duration::seconds(1);

        let mut rx = ctx.state.broadcast_tx.subscribe();
        let mut frozen_ticks = || {
            let mut ticks = Vec::new();
            while !rx.is_empty() {
                let frame = rx.try_recv().unwrap();
                if frame.starts_with(&[crate::protocol::OP_SERVER_TICK_SYNC, SeasonPhase::Frozen.as_u8()]) {
                    ticks.push(u32::from_le_bytes(frame[2..6].try_into().unwrap()));
                }
            }
            ticks
        };
        let freeze_log_count = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM player_logs WHERE season_id = ? AND category = 'system' AND summary LIKE '%凍結フェーズへ移行%'",
            )
            .bind(season_id)
            .fetch_one(&ctx.state.pool)
            .await
            .unwrap()
        };
        let ran_active = case_name == "after_active_tick";
        if ran_active {
            let (candidate, _) = watch_state.select_tick_candidate(&ctx.state, t_before_end).await;
            let (slot, mk, hk, boundary) = candidate.unwrap();
            assert!(!boundary);
            assert_eq!(mk, end_mk - 5);
            let summary = ctx.state
                .execute_scheduled_tick_for_slot(false, mk, hk, slot, t_before_end)
                .await.unwrap().unwrap();
            assert_eq!(summary.tick_number, rules.max_ticks - 1);
            watch_state.record_tick_succeeded(&ctx.state, mk, hk).await;
        } else if case_name == "across_lock_wait" {
            // 直前枠(end_dt - 5m)が未実行の状態で end_dt - 1s に候補を選び、排他待ちで end_dt をまたぐ
            let (cand_active, _) = watch_state
                .select_tick_candidate(&ctx.state, t_before_end)
                .await;
            let (slot_dt, slot_mk, hour_key, is_boundary) =
                cand_active.expect("終了直前のActive枠が候補選定されるべきです");
            assert!(!is_boundary);

            let clock_ts = Arc::new(parking_lot::Mutex::new(t_before_end));
            let clock_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let action_guard = ctx.state.action_mutex.lock().await;
            let st_exec = Arc::clone(&ctx.state);
            let exec_clock = {
                let c = Arc::clone(&clock_ts);
                let calls = Arc::clone(&clock_calls);
                move || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    *c.lock()
                }
            };
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
            let exec_task = tokio::spawn(async move {
                let _ = entered_tx.send(());
                st_exec
                    .execute_scheduled_tick_for_slot_with_clock(
                        is_boundary,
                        slot_mk,
                        hour_key,
                        slot_dt,
                        exec_clock,
                    )
                    .await
            });
            entered_rx.await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert!(!exec_task.is_finished());
            assert_eq!(clock_calls.load(Ordering::SeqCst), 0);
            *clock_ts.lock() = t_at_end;
            drop(action_guard);

            assert!(exec_task.await.unwrap().unwrap().is_none());
            assert_eq!(clock_calls.load(Ordering::SeqCst), 1);
        } else {
            // 直前枠は既実行済みで、end_dt - 1s の候補選定は None になる
            watch_state.last_tick_minute = Some((end_dt - chrono::Duration::minutes(5)).timestamp() / 60);
            let (cand_none, _) = watch_state
                .select_tick_candidate(&ctx.state, t_before_end)
                .await;
            assert!(cand_none.is_none());
        }

        // 周回末尾の phase_now (= end_dt) で未選定の自然終了境界を検知し、Frozen 記録を次周回へ先送りする
        assert!(
            watch_state.has_unselected_natural_end_boundary(&ctx.state, t_at_end),
            "{}: 自然終了をまたいだ直後は未選定終了枠のため Frozen 記録を先送りするべきです",
            case_name
        );
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            u8::from(ran_active)
        );
        assert_eq!(freeze_log_count().await, 0);
        assert!(frozen_ticks().is_empty());
        assert!(!ctx.state.is_phase_already_synced(season_id, SeasonPhase::Frozen));

        // 次の周回で自然終了Tickが1回だけ選定・実行されること
        let (cand_end, _) = watch_state
            .select_tick_candidate(&ctx.state, t_next_iter)
            .await;
        let (b_dt, b_mk, b_hk, is_boundary) =
            cand_end.expect("次周回で自然終了枠が候補選定されるべきです");
        assert!(is_boundary);
        assert_eq!(b_mk, end_mk);

        let exec_end = ctx
            .state
            .execute_scheduled_tick_for_slot(true, b_mk, b_hk, b_dt, t_next_iter)
            .await
            .unwrap()
            .expect("自然終了Tickが1回実行されるべきです");
        assert_eq!(exec_end.tick_number, rules.max_ticks);
        assert_eq!(
            ctx.state.board.read().cells[ctx.state.board.read().idx(target_x, target_y)]
                .assimilation_ticks(),
            1 + u8::from(ran_active)
        );
        watch_state.record_tick_succeeded(&ctx.state, b_mk, b_hk).await;
        assert!(!watch_state.has_unselected_natural_end_boundary(
            &ctx.state,
            t_next_iter,
        ));
        watch_state
            .boundary_tracker
            .commit_phase(SeasonPhase::Frozen, true);

        // さらに次の周回では2回目が選ばれないこと
        let (cand_second, _) = watch_state
            .select_tick_candidate(&ctx.state, end_dt + chrono::Duration::seconds(10))
            .await;
        assert!(cand_second.is_none());
        assert_eq!(freeze_log_count().await, 1);
        assert_eq!(frozen_ticks(), vec![rules.max_ticks]);
        assert!(ctx.state.is_phase_already_synced(season_id, SeasonPhase::Frozen));

        ctx.state.pool.close().await;
        drop(ctx);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn downtime_crossing_earlier_custom_limit_and_natural_end_does_not_advance_board() {
    use chrono::TimeZone;

    // 早いカスタム上限の補完猶予切れと自然終了の両方を停止中にまたいで復帰した場合、
    // 自然終了枠がカスタム最終枠の代わりに盤面を進めてはいけないことを検証する。
    let (temp_dir, cfg) = temp_bootstrap_config("downtime_earlier_custom_limit_and_natural_end");
    let t_init = Utc.with_ymd_and_hms(2026, 5, 10, 11, 50, 0).unwrap();
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");

    let season_id = ctx.state.current_season_id();
    let cycle_id = ctx.state.current_cycle_id();
    let mut rules = ctx.state.current_game_rules();
    rules.tick_interval_minutes = 60;
    rules.max_ticks = 3;
    let schedule = crate::season::SeasonSchedule::from_rules(rules);
    assert!(rules.max_ticks < schedule.max_ticks(cycle_id));
    let anchor = ctx.state.refill_anchor_utc(schedule);
    let end_dt = crate::season::cycle_end_utc(cycle_id, schedule);
    let end_mk = end_dt.timestamp() / 60;
    let t_setup = anchor + chrono::Duration::minutes(121); // Tick 2（カスタム上限3の直前）
    crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || t_setup)
        .await
        .unwrap();
    assert_eq!(ctx.state.auto_frozen_season_id.load(Ordering::Acquire), 0);

    let (_cx, _cy, target_x, target_y) = {
        let mut board = ctx.state.board.write();
        let mut pair = None;
        'outer: for y in 1..(board.height - 1) {
            for x in 1..(board.width - 2) {
                let i0 = board.idx(x, y);
                let i1 = board.idx(x + 1, y);
                if board.cells[i0].is_land() && board.cells[i1].is_land() {
                    pair = Some((x, y, x + 1, y));
                    break 'outer;
                }
            }
        }
        let (cx, cy, tx, ty) = pair.expect("隣接する陸地セルが存在すること");
        let i0 = board.idx(cx, cy);
        let i1 = board.idx(tx, ty);
        board.cells[i0].faction_id = 1;
        board.cells[i0].color_id = 1;
        board.cells[i0].layers = 1;
        board.cells[i0].set_core(true);
        board.cells[i1].faction_id = 1;
        board.cells[i1].color_id = 1;
        board.cells[i1].layers = 1;
        board.cells[i1].set_core(false);
        board.cells[i1].set_assimilation_ticks(0);
        board.mark_chunk_dirty(cx, cy);
        board.mark_chunk_dirty(tx, ty);
        (cx, cy, tx, ty)
    };
    let now_str = t_setup.to_rfc3339();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, is_extinct, ever_had_territory, created_at) VALUES (1, ?, 'EarlierLimitDowntime', 1, 1, 2, 1, 0, 1, ?)",
    )
    .bind(season_id)
    .bind(&now_str)
    .execute(&ctx.state.pool)
    .await
    .unwrap();
    let payloads = {
        let board = ctx.state.board.write();
        board
            .take_dirty_chunks()
            .into_iter()
            .map(|cid| (cid, board.extract_chunk_bytes(cid)))
            .collect::<Vec<_>>()
    };
    {
        let mut tx = crate::db::begin_immediate(&ctx.state.pool).await.unwrap();
        crate::db::save_chunks_in_tx(&mut tx, season_id, &payloads)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    // 停止中にカスタム上限最終枠(3h)の猶予切れと自然終了(end_dt)の両方をまたぎ、end_dt + 5s に復帰する
    let t_recover = end_dt + chrono::Duration::seconds(5);
    ctx.state.pool.close().await;
    drop(ctx);
    let ctx_rec = bootstrap_server_with_clock(cfg, move || t_recover)
        .await
        .expect("自然終了後の再起動が成功すること");
    assert_eq!(ctx_rec.state.phase_at(t_recover), SeasonPhase::Frozen);

    let mut ws_rec = TickWatchState::new(
        &ctx_rec.state,
        ctx_rec.is_resumed_existing_season,
        ctx_rec.init_last_tick_hour,
        ctx_rec.init_last_tick_minute,
        t_recover,
    );
    let (cand_rec, _) = ws_rec.select_tick_candidate(&ctx_rec.state, t_recover).await;
    assert!(
        cand_rec.is_none(),
        "早いカスタム上限が既に補完不能なら自然終了枠が候補選定されてはいけません"
    );
    assert!(
        ctx_rec
            .state
            .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, t_recover)
            .await
            .unwrap()
            .is_none(),
        "早いカスタム上限が既に補完不能なら自然終了枠が直接実行されてはいけません"
    );
    assert_eq!(
        ctx_rec.state.board.read().cells[ctx_rec.state.board.read().idx(target_x, target_y)]
            .assimilation_ticks(),
        0,
        "自然終了枠で盤面を進めてはいけません"
    );

    ctx_rec.state.pool.close().await;
    drop(ctx_rec);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn issue2_resumed_existing_db_crossing_natural_end_on_first_iteration_executes_end_boundary_tick() {
    use chrono::TimeZone;

    let (temp_dir, cfg) = temp_bootstrap_config("issue2_resumed_natural_end");
    let jst = crate::season::jst_offset();
    // 2026-11-01 00:00 JST 起点、1か月開催（終了境界 = 2026-11-30 00:00 JST）
    let t_init = jst
        .with_ymd_and_hms(2026, 11, 2, 12, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");
    let mut rules = ctx.state.current_game_rules();
    rules.season_origin_month = 202611;
    rules.season_months = 1;
    rules.season_start_day = 1;
    rules.season_start_hour = 0;
    rules.season_start_minute = 0;
    rules.tick_interval_minutes = 60;
    let schedule = SeasonSchedule::from_rules(rules);
    rules.max_ticks = schedule.max_ticks(1);
    rules.max_ticks_auto = Some(true);
    crate::db::save_setting(&ctx.state.pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    crate::db::save_setting(&ctx.state.pool, "last_active_cycle_id", "1")
        .await
        .unwrap();
    let end_dt = crate::season::cycle_end_utc(1, schedule);
    let end_mk = end_dt.timestamp() / 60;

    // 既存DBを終了30秒前に再起動し、保存済みの Active 状態を復元する
    let t_restart = end_dt - chrono::Duration::seconds(30);
    ctx.state.pool.close().await;
    drop(ctx);

    let ctx2 = bootstrap_server_with_clock(cfg.clone(), move || t_restart)
        .await
        .expect("終了直前の既存DB再開が成功すること");
    assert!(ctx2.is_resumed_existing_season);
    assert_eq!(ctx2.state.phase_at(t_restart), SeasonPhase::Active);

    let mut ws = TickWatchState::new(
        &ctx2.state,
        ctx2.is_resumed_existing_season,
        ctx2.init_last_tick_hour,
        ctx2.init_last_tick_minute,
        t_restart,
    );

    // 1周目: 候補選定は終了前(end_dt - 1s)、同じ周回の末尾フェーズ評価は終了後(end_dt + 1s)
    let t_before_end = end_dt - chrono::Duration::seconds(1);
    let t_after_end = end_dt + chrono::Duration::seconds(1);
    let (cand1, _) = ws.select_tick_candidate(&ctx2.state, t_before_end).await;
    assert!(cand1.is_none());
    assert!(
        ws.has_unselected_natural_end_boundary(&ctx2.state, t_after_end),
        "既存DB再開の初回周回で自然終了をまたいだ場合、終了枠を消化するまで凍結確定を保留するべきです"
    );

    // 2周目: 終了境界Tickが正当に選定・1回だけ実行されること
    let (cand2, _) = ws.select_tick_candidate(&ctx2.state, t_after_end).await;
    let (slot_dt, slot_mk, hk, is_boundary) =
        cand2.expect("2周目で自然終了境界Tickが選定されるべきです");
    assert!(is_boundary);
    assert_eq!(slot_mk, end_mk);
    let summary = ctx2
        .state
        .execute_scheduled_tick_for_slot(is_boundary, slot_mk, hk, slot_dt, t_after_end)
        .await
        .unwrap()
        .expect("自然終了境界Tickが実行されるべきです");
    assert_eq!(summary.tick_number, (end_dt - t_init).num_hours() as u32);
    ws.record_tick_succeeded(&ctx2.state, slot_mk, hk).await;

    // すでに処理済みの終了枠は繰り返されないこと
    let (cand3, _) = ws.select_tick_candidate(&ctx2.state, t_after_end).await;
    assert!(cand3.is_none(), "処理済みの自然終了枠を繰り返してはいけません");

    // 終了後に初めて起動した場合の有効な補完も維持されること（last_tick_minute/hour を未消化へ戻して再起動）
    let t_after_restart = end_dt + chrono::Duration::minutes(2);
    sqlx::query("DELETE FROM game_settings WHERE key IN ('last_tick_minute', 'last_tick_hour', 'last_synced_phase')")
        .execute(&ctx2.state.pool)
        .await
        .unwrap();
    ctx2.state.pool.close().await;
    drop(ctx2);

    let ctx3 = bootstrap_server_with_clock(cfg, move || t_after_restart)
        .await
        .expect("終了後の初回再開が成功すること");
    let mut ws3 = TickWatchState::new(
        &ctx3.state,
        ctx3.is_resumed_existing_season,
        ctx3.init_last_tick_hour,
        ctx3.init_last_tick_minute,
        t_after_restart,
    );
    let (cand_catchup, _) = ws3.select_tick_candidate(&ctx3.state, t_after_restart).await;
    assert!(
        cand_catchup.is_some_and(|(_, mk, _, b)| b && mk == end_mk),
        "終了後に初めて起動した場合の有効な終了境界補完は維持されるべきです"
    );

    ctx3.state.pool.close().await;
    drop(ctx3);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn issue3_expired_final_tick_accelerated_by_manual_offset_does_not_run_at_natural_end() {
    use chrono::TimeZone;

    let (temp_dir, cfg) = temp_bootstrap_config("issue3_manual_offset_expired_limit");
    let jst = crate::season::jst_offset();
    let t_init = jst
        .with_ymd_and_hms(2026, 11, 1, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let ctx = bootstrap_server_with_clock(cfg.clone(), move || t_init)
        .await
        .expect("初回起動が成功すること");
    let mut rules = ctx.state.current_game_rules();
    rules.season_origin_month = 202611;
    rules.season_months = 1;
    rules.season_start_day = 1;
    rules.season_start_hour = 0;
    rules.season_start_minute = 0;
    rules.tick_interval_minutes = 60;
    let schedule = SeasonSchedule::from_rules(rules);
    // 設定上限は暦と完全一致だが、手動Tickを1回加算したため実際の上限到達は自然終了の1時間前になる
    rules.max_ticks = schedule.max_ticks(1);
    rules.max_ticks_auto = Some(true);
    crate::db::save_setting(&ctx.state.pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    crate::db::save_setting(&ctx.state.pool, "last_active_cycle_id", "1")
        .await
        .unwrap();
    crate::db::save_setting(&ctx.state.pool, "manual_tick_offset", "1")
        .await
        .unwrap();
    let end_dt = crate::season::cycle_end_utc(1, schedule);
    let end_mk = end_dt.timestamp() / 60;

    // 停止中に実際の上限到達枠(end_dt - 1h)の補完猶予を過ぎ、自然終了直後(end_dt + 5s)に復帰する
    let t_recover = end_dt + chrono::Duration::seconds(5);
    ctx.state.pool.close().await;
    drop(ctx);

    let ctx_rec = bootstrap_server_with_clock(cfg, move || t_recover)
        .await
        .expect("自然終了後の復帰起動が成功すること");
    assert_eq!(ctx_rec.state.phase_at(t_recover), SeasonPhase::Frozen);
    assert!(
        ctx_rec.state.has_earlier_custom_limit_before_natural_end(
            ctx_rec.state.current_game_rules(),
            None,
            *ctx_rec.state.manual_tick_offset.read(),
            ctx_rec.state.current_cycle_id(),
        ),
        "設定上限が暦と同じでも手動Tick加算で上限到達が早まる場合は true を返すべきです"
    );

    let mut ws = TickWatchState::new(
        &ctx_rec.state,
        ctx_rec.is_resumed_existing_season,
        ctx_rec.init_last_tick_hour,
        ctx_rec.init_last_tick_minute,
        t_recover,
    );
    let (cand, _) = ws.select_tick_candidate(&ctx_rec.state, t_recover).await;
    assert!(
        cand.is_none(),
        "猶予切れの最終Tickの代替として自然終了枠を選定してはいけません"
    );
    assert!(
        ctx_rec
            .state
            .execute_scheduled_tick_for_slot(true, end_mk, None, end_dt, t_recover)
            .await
            .unwrap()
            .is_none(),
        "猶予切れの最終Tickの代替として自然終了枠を実行してはいけません"
    );
    assert!(
        ctx_rec
            .state
            .is_phase_already_synced(ctx_rec.state.current_season_id(), SeasonPhase::Frozen),
        "猶予切れなら盤面処理なしで凍結確定されているべきです"
    );

    // 盤面再生成で1Tick控除されている場合は (max_ticks - 1) + 1 = max_ticks で自然終了と一致するため false になること
    let regen_at = crate::season::cycle_start_utc(1, schedule) + chrono::Duration::hours(1);
    *ctx_rec.state.map_regenerated_at.write() = Some(regen_at);
    assert!(
        !ctx_rec.state.has_earlier_custom_limit_before_natural_end(
            ctx_rec.state.current_game_rules(),
            None,
            1,
            1,
        ),
        "手動加算1と再生成控除1が相殺して自然終了が上限到達枠となる場合は自然終了枠を許可するべきです"
    );

    ctx_rec.state.pool.close().await;
    drop(ctx_rec);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn issue5_fixed_max_ticks_matching_intermediate_month_stays_fixed_for_continuous_and_restart() {
    use chrono::TimeZone;

    let jst = crate::season::jst_offset();
    // 起点 2026-03（cycle 1: 31日, cycle 2: 2026-04 30日, cycle 3: 2026-05 31日）
    let mut base_rules = crate::board::GameRulesConfig::default();
    base_rules.season_origin_month = 202603;
    base_rules.season_months = 1;
    base_rules.season_start_day = 1;
    base_rules.season_start_hour = 0;
    base_rules.season_start_minute = 0;
    base_rules.tick_interval_minutes = 60;
    let schedule = SeasonSchedule::from_rules(base_rules);
    let mar_cal = schedule.max_ticks(1);
    let apr_cal = schedule.max_ticks(2);
    let may_cal = schedule.max_ticks(3);
    assert_ne!(mar_cal, apr_cal);
    assert_eq!(mar_cal, may_cal);

    // 3月（31日）に固定値として4月（30日）の暦上限と偶然一致する値 apr_cal を指定する
    let mut fixed_rules = base_rules;
    fixed_rules.max_ticks = apr_cal;
    fixed_rules.max_ticks_auto = Some(false);

    let t_mar = jst.with_ymd_and_hms(2026, 3, 15, 0, 0, 0).unwrap().with_timezone(&Utc);
    let t_apr = jst.with_ymd_and_hms(2026, 4, 15, 0, 0, 0).unwrap().with_timezone(&Utc);
    let t_may = jst.with_ymd_and_hms(2026, 5, 15, 0, 0, 0).unwrap().with_timezone(&Utc);

    // ケースA: 連続運転（3月 -> 4月 -> 5月）
    let (dir_a, cfg_a) = temp_bootstrap_config("issue5_continuous");
    let ctx_a = bootstrap_server_with_clock(cfg_a, move || t_mar)
        .await
        .expect("連続運転の3月起動が成功すること");
    *ctx_a.state.game_rules.write() = fixed_rules;
    crate::db::save_setting(&ctx_a.state.pool, "game_rules", &serde_json::to_string(&fixed_rules).unwrap()).await.unwrap();
    ctx_a.state.season_cycle_id.store(1, Ordering::Release);
    crate::db::save_setting(&ctx_a.state.pool, "last_active_cycle_id", "1").await.unwrap();

    assert!(ctx_a.state.check_season_rollover_with_clock(move || t_apr).await.unwrap());
    assert_eq!(ctx_a.state.current_game_rules().max_ticks, apr_cal);
    assert_eq!(ctx_a.state.current_game_rules().max_ticks_auto, Some(false));

    assert!(ctx_a.state.check_season_rollover_with_clock(move || t_may).await.unwrap());
    let rules_a_may = ctx_a.state.current_game_rules();
    assert_eq!(
        rules_a_may.max_ticks, apr_cal,
        "4月で暦上限と偶然一致しても5月に暦追従へ変わってはいけません"
    );
    assert_eq!(rules_a_may.max_ticks_auto, Some(false));
    assert_eq!(crate::db::load_game_rules(&ctx_a.state.pool).await.unwrap(), rules_a_may);
    ctx_a.state.pool.close().await;
    drop(ctx_a);
    let _ = std::fs::remove_dir_all(&dir_a);

    // ケースB: 4月を停止して飛ばし、3月のDBから5月に直接再起動する
    let (dir_b, cfg_b) = temp_bootstrap_config("issue5_skip_restart");
    let ctx_b1 = bootstrap_server_with_clock(cfg_b.clone(), move || t_mar)
        .await
        .expect("停止再開テストの3月起動が成功すること");
    crate::db::save_setting(&ctx_b1.state.pool, "game_rules", &serde_json::to_string(&fixed_rules).unwrap()).await.unwrap();
    crate::db::save_setting(&ctx_b1.state.pool, "last_active_cycle_id", "1").await.unwrap();
    ctx_b1.state.pool.close().await;
    drop(ctx_b1);

    let ctx_b2 = bootstrap_server_with_clock(cfg_b, move || t_may)
        .await
        .expect("5月への停止再開が成功すること");
    let rules_b_may = ctx_b2.state.current_game_rules();
    assert_eq!(
        rules_b_may.max_ticks, rules_a_may.max_ticks,
        "連続運転と途中月停止再開で終了条件が一致するべきです"
    );
    assert_eq!(rules_b_may.max_ticks_auto, Some(false));
    assert_eq!(crate::db::load_game_rules(&ctx_b2.state.pool).await.unwrap(), rules_b_may);
    ctx_b2.state.pool.close().await;
    drop(ctx_b2);
    let _ = std::fs::remove_dir_all(&dir_b);
}

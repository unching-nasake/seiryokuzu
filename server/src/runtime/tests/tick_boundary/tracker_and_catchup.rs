use super::*;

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

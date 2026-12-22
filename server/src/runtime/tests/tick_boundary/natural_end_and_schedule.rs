use super::*;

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

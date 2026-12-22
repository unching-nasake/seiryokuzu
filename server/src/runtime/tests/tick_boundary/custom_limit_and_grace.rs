use super::*;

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

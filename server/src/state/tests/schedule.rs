use super::super::*;
use super::helpers::*;
use crate::db::{init_memory_db, load_setting};

#[tokio::test]
async fn custom_tick_interval_refills_ap_every_tick_and_persists_tick_offset() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202603, 7);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().tick_interval_minutes = 10;

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_custom', 'h', 25, 0, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    // 毎時10分（非00分）の固定時刻でカスタム Tick 間隔 (10分) の定期ティックを実行し、毎Tick AP 補充とオフセット永続化が行われることを検証
    let fixed_now = crate::season::jst_offset()
        .with_ymd_and_hms(2026, 3, 7, 0, 10, 0)
        .unwrap()
        .with_timezone(&Utc);
    let summary = state
        .execute_scheduled_tick(
            false,
            fixed_now.timestamp() / 60,
            Some((fixed_now.timestamp() / 3600, 15)),
            fixed_now,
        )
        .await
        .unwrap()
        .expect("10分間隔設定の10分時点では定期ティックが実行されるべきです");
    assert_eq!(summary.tick_number, 1);

    let ap: i64 = sqlx::query("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap()
        .get("ap");
    assert!(
        ((25 + DEFAULT_TICK_AP_MIN)..=(25 + DEFAULT_TICK_AP_MAX)).contains(&ap),
        "カスタム Tick 間隔時も毎Tick AP 補充が行われるべきです (ap={})",
        ap
    );

    let saved_offset = crate::db::load_setting(&state.pool, "manual_tick_offset").await;
    assert_eq!(
        saved_offset.as_deref(),
        Some("1"),
        "manual_tick_offset が DB に永続化されているべきです"
    );
}

#[tokio::test]
async fn auto_freeze_overrides_manual_active_phase_when_max_ticks_reached() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().max_ticks = 2;

    let s1 = state.execute_hourly_tick(false).await.unwrap();
    assert_eq!(s1.tick_number, 1);
    assert_eq!(state.current_phase(), SeasonPhase::Active);

    let s2 = state.execute_hourly_tick(false).await.unwrap();
    assert_eq!(s2.tick_number, 2);
    assert_eq!(
        state.current_phase(),
        SeasonPhase::Frozen,
        "phase_override=Active でも max_ticks 到達で自動凍結されるべきです"
    );
}

#[tokio::test]
async fn auto_frozen_manual_active_season_preserves_results_until_override_cleared() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let current_target = crate::season::compute_cycle_id(Utc::now(), SeasonSchedule { origin: 2020 * 12, ..Default::default() });
    let old_season = current_target.saturating_sub(1);
    let state = AppState::new(test_config(), pool, board, params, old_season);
    state.game_rules.write().season_origin_month = 202001;

    *state.phase_override.write() = Some(SeasonPhase::Active);
    state
        .auto_frozen_season_id
        .store(old_season, Ordering::Release);

    // 手動固定中は自動凍結済みでも即座にロールオーバーせず結果発表（凍結）を維持する
    let rolled_while_override = state.check_season_rollover().await.unwrap();
    assert!(
        !rolled_while_override,
        "手動フェーズ固定中は自動凍結済みであっても即時ロールオーバーしてはいけません"
    );
    assert_eq!(state.current_season_id(), old_season);
    assert_eq!(state.current_phase(), SeasonPhase::Frozen);

    // 手動固定を解除（自動判定へ復帰）すると次シーズンへロールオーバーする
    *state.phase_override.write() = None;
    let rolled_after_clear = state.check_season_rollover().await.unwrap();
    assert!(
        rolled_after_clear,
        "手動固定解除後は次シーズンへ自動ロールオーバーするべきです"
    );
    assert_eq!(state.current_season_id(), current_target);
    assert!(state.phase_override.read().is_none());
}

#[tokio::test]
async fn quarterly_schedule_defers_rollover_until_next_prep() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    let initial_max_ticks = state.current_game_rules().max_ticks;
    state.game_rules.write().season_months = 3;
    assert!(!state.check_season_rollover().await.unwrap());
    state.game_rules.write().season_origin_month = 202001;
    let target = crate::season::compute_cycle_id(Utc::now(), state.current_schedule());
    assert!(state.check_season_rollover().await.unwrap());
    assert_eq!(state.current_cycle_id(), target);
    assert_eq!(state.current_game_rules().max_ticks, initial_max_ticks);
}

#[tokio::test]
async fn sync_tick_offset_and_scheduled_tick_boundary_and_dedup() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    // 初期状態（標準自動）から手動 Active へ切り替えても、自然凍結時に 48 を引き継がないこと
    let jst = crate::season::jst_offset();
    let default_rules = GameRulesConfig {
        tick_interval_minutes: 60,
        max_ticks: 48,
        ..state.current_game_rules()
    };
    let fri_1500 = jst.with_ymd_and_hms(2026, 11, 20, 15, 0, 0).unwrap().with_timezone(&Utc);
    let sat_0200 = jst.with_ymd_and_hms(2026, 11, 21, 2, 0, 0).unwrap().with_timezone(&Utc);
    let sat_1000 = jst.with_ymd_and_hms(2026, 11, 21, 10, 0, 0).unwrap().with_timezone(&Utc);
    let mon_1000 = jst.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap().with_timezone(&Utc);

    assert_eq!(
        state.compute_synced_tick_offset_for_mode_change_at(
            mon_1000,
            default_rules,
            Some(SeasonPhase::Active)
        ),
        0
    );

    // カスタムモードで3ティック進めた後、標準週末自動モードへ戻しても発散しないこと（全フェーズの固定時刻で決定論検証）
    *state.phase_override.write() = Some(SeasonPhase::Active);
    state.game_rules.write().max_ticks = 10;
    for _ in 0..3 {
        state.execute_hourly_tick(false).await.unwrap();
    }
    assert_eq!(state.actual_tick_number(), 3);

    // Preparation (金曜15:00): 準備フェーズ中は 0 ティック扱い
    let off_prep =
        state.compute_synced_tick_offset_for_mode_change_at(fri_1500, default_rules, None);
    assert_eq!(off_prep, 0);
    assert_eq!(state.actual_tick_number_with_at(fri_1500, default_rules, None, off_prep), 0);

    // Active序盤 (土曜02:00): base=2 -> synced_offset=1, actual=3
    let off_sat2 =
        state.compute_synced_tick_offset_for_mode_change_at(sat_0200, default_rules, None);
    assert_eq!(off_sat2, 1);
    assert_eq!(state.actual_tick_number_with_at(sat_0200, default_rules, None, off_sat2), 3);

    // Active後半 (土曜10:00): base=10 -> synced_offset=0, actual=10
    let off_sat10 =
        state.compute_synced_tick_offset_for_mode_change_at(sat_1000, default_rules, None);
    assert_eq!(off_sat10, 0);
    assert_eq!(state.actual_tick_number_with_at(sat_1000, default_rules, None, off_sat10), 10);

    // Frozen (月曜10:00): base=696 -> synced_offset=0, actual=696
    let synced_offset =
        state.compute_synced_tick_offset_for_mode_change_at(mon_1000, default_rules, None);
    assert_eq!(synced_offset, 0);
    assert_eq!(
        state.actual_tick_number_with_at(mon_1000, default_rules, None, synced_offset),
        696
    );
    *state.manual_tick_offset.write() = synced_offset;
    *state.game_rules.write() = default_rules;
    *state.phase_override.write() = None;

    // 境界フラグ (allow_when_frozen_boundary=true) でも、標準ルール以外のカスタム設定や
    // 月曜 00:00 JST 以外の時刻では action_mutex 内の再検証でスキップされること
    let sat_0000 = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0015 = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 15, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mon_0000 = jst
        .with_ymd_and_hms(2026, 12, 19, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);

    state.game_rules.write().max_ticks = 10;
    let boundary_custom = state
        .execute_scheduled_tick(true, 999_999, Some((16_666, 0)), mon_0000)
        .await
        .unwrap();
    assert!(
        boundary_custom.is_none(),
        "終了境界時刻と一致しない場合は境界ティック再検証でスキップされるべきです"
    );
    state.game_rules.write().max_ticks = 200;
    let boundary_over_week = state
        .execute_scheduled_tick(true, 999_999, Some((16_666, 0)), mon_0000)
        .await
        .unwrap();
    assert!(
        boundary_over_week.is_none(),
        "週間上限超過設定時は境界ティック再検証でスキップされるべきです"
    );
    state.game_rules.write().max_ticks = 10;

    // Active フェーズ・対象分（00分）では実行され、非対象分（15分）や同一 minute_key 再実行はスキップされること
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 0;
    let non_due = state
        .execute_scheduled_tick(false, 999_998, Some((16_666, 0)), sat_0015)
        .await
        .unwrap();
    assert!(
        non_due.is_none(),
        "60分間隔で00分以外の時刻はスキップされるべきです"
    );

    let before_offset = *state.manual_tick_offset.read();
    let res1 = state
        .execute_scheduled_tick(false, 999_999, Some((16_666, 0)), sat_0000)
        .await
        .unwrap();
    assert!(res1.is_some());
    assert_eq!(*state.manual_tick_offset.read(), before_offset + 1);

    let res2 = state
        .execute_scheduled_tick(false, 999_999, Some((16_666, 0)), sat_0000)
        .await
        .unwrap();
    assert!(
        res2.is_none(),
        "同一 minute_key での定期ティック再実行はスキップされるべきです"
    );
}

#[tokio::test]
async fn scheduled_tick_refills_ap_every_tick_and_dedups_same_slot() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 96;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (username, password_hash, ap, faction_id, created_at) VALUES ('u_ap', 'h', 10, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap_cfg = state.ap_config.write();
        ap_cfg.refill_min = 5;
        ap_cfg.refill_max = 5;
    }

    let jst = crate::season::jst_offset();
    let sat_0100 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mk1 = sat_0100.timestamp() / 60;

    // 1回目: 30分TickでAP補充が同時実行され、同一スロット再実行はスキップされて二重補充しない
    let ticked1 = state
        .execute_scheduled_tick(false, mk1, None, sat_0100)
        .await
        .unwrap();
    assert!(ticked1.is_some());
    let dup = state
        .execute_scheduled_tick(false, mk1, None, sat_0100)
        .await
        .unwrap();
    assert!(dup.is_none());

    let ap_after_first: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE username = 'u_ap'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_first, 15, "同一スロット再実行では二重補充されてはいけません");

    // 2回目: 次の30分Tick (01:30) でも同様にAP補充が実行される
    let sat_0130 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mk2 = sat_0130.timestamp() / 60;
    let ticked2 = state
        .execute_scheduled_tick(false, mk2, None, sat_0130)
        .await
        .unwrap();
    assert!(ticked2.is_some());

    let ap_after_second: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE username = 'u_ap'")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_second, 20, "毎TickごとにAP補充されるべきです");
}

#[tokio::test]
async fn scheduled_tick_skips_saturday_midnight_start_and_boundary_skips_ap_refill() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202603, 7);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = crate::season::SeasonSchedule::from_rules(*rules).max_ticks(1);
    }

    // 2026-03-07 00:00:00 JST (= 2026-03-06 15:00:00 UTC) は土曜00:00の開幕瞬間
    let sat_midnight_utc = chrono::Utc
        .with_ymd_and_hms(2026, 3, 6, 15, 0, 0)
        .unwrap();
    let sat_min = sat_midnight_utc.timestamp() / 60;
    let sat_hour = (sat_midnight_utc.timestamp() / 3600, 15u32);
    let sat_res = state
        .execute_scheduled_tick(false, sat_min, Some(sat_hour), sat_midnight_utc)
        .await
        .unwrap();
    assert!(
        sat_res.is_none(),
        "通常スケジュールの土曜00:00 JST開幕瞬間はティックがスキップされるべきです"
    );

    // 2026-03-07 01:00:00 JST (= 2026-03-06 16:00:00 UTC) は土曜01:00のため実行されること
    let sat_0100_utc = chrono::Utc
        .with_ymd_and_hms(2026, 3, 6, 16, 0, 0)
        .unwrap();
    let sat_0100_min = sat_0100_utc.timestamp() / 60;
    let sat_0100_hour = (sat_0100_utc.timestamp() / 3600, 16u32);
    let sat_0100_res = state
        .execute_scheduled_tick(false, sat_0100_min, Some(sat_0100_hour), sat_0100_utc)
        .await
        .unwrap()
        .expect("通常スケジュールの土曜01:00 JSTではティックが実行されるべきです");
    assert_eq!(
        sat_0100_res.tick_number, 1,
        "土曜01:00 JSTの初回ティック番号は1になるべきです"
    );

    // ユーザーを作成して AP を確認し、月曜00:00 JST終了境界ティックでAP補充されないことを確認
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u1', 'h', 0, 10, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // 2026-03-09 00:00:00 JST (= 2026-03-08 15:00:00 UTC) は月曜00:00の凍結境界
    let mon_midnight_utc = chrono::Utc
        .with_ymd_and_hms(2026, 4, 5, 15, 0, 0)
        .unwrap();
    let mon_min = mon_midnight_utc.timestamp() / 60;
    let mon_hour = (mon_midnight_utc.timestamp() / 3600, 15u32);
    let mon_res = state
        .execute_scheduled_tick(true, mon_min, Some(mon_hour), mon_midnight_utc)
        .await
        .unwrap()
        .expect("月曜00:00 JSTの終了境界ティック自体は実行されるべきです");
    assert_eq!(
        mon_res.tick_number, 720,
        "月曜00:00 JSTの終了境界ティック番号は720になるべきです"
    );

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ap_after, 10,
        "月曜00:00 JSTの終了境界ティックではAP補充が行われないべきです"
    );
}

#[tokio::test]
async fn execute_scheduled_tick_normalizes_hour_key_inside_action_mutex() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202603, 7);
    *state.phase_override.write() = Some(SeasonPhase::Active);

    // 非60分モード時に Some(hour_key) が渡されても last_tick_hour を保存しない
    state.game_rules.write().tick_interval_minutes = 15;
    let t1 = crate::season::jst_offset()
        .with_ymd_and_hms(2026, 3, 7, 1, 15, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mk1 = t1.timestamp() / 60;
    let hk1 = (t1.timestamp() / 3600, t1.hour());
    let res1 = state
        .execute_scheduled_tick(false, mk1, Some(hk1), t1)
        .await
        .unwrap();
    assert!(res1.is_some());
    assert_eq!(load_setting(&state.pool, "last_tick_hour").await, None);

    // 60分モード時に hour_key=None が渡されても now から自動算出して保存し、同一時間の再実行を防ぐ
    state.game_rules.write().tick_interval_minutes = 60;
    let t2 = crate::season::jst_offset()
        .with_ymd_and_hms(2026, 3, 7, 2, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mk2 = t2.timestamp() / 60;
    let res2 = state
        .execute_scheduled_tick(false, mk2, None, t2)
        .await
        .unwrap();
    assert!(res2.is_some());
    let expected_hk2 = format!("{}:{}", t2.timestamp() / 3600, t2.hour());
    assert_eq!(
        load_setting(&state.pool, "last_tick_hour").await.as_deref(),
        Some(expected_hk2.as_str())
    );

    // last_tick_minute を別値にずらしても last_tick_hour 一致によりスキップされる
    crate::db::save_setting(&state.pool, "last_tick_minute", &(mk2 - 1).to_string())
        .await
        .unwrap();
    let res2_dup = state
        .execute_scheduled_tick(false, mk2, None, t2)
        .await
        .unwrap();
    assert!(res2_dup.is_none());
}

#[test]
fn ap_config_rejects_legacy_json_and_initial_ap_validation() {
    let current: ApConfig = serde_json::from_str(
        r#"{"initial_ap":25,"max_ap":100,"endgame_threshold_pct":20,"endgame_ap_multiplier":2.0,"refill_min":5,"refill_max":10}"#,
    )
    .unwrap();
    assert_eq!(current.initial_ap, 25);
    assert!(current.validate().is_ok());
    assert_eq!(current.initial_ap_clamped(), 25);

    assert!(serde_json::from_str::<ApConfig>(r#"{"initial_ap_min":30,"initial_ap_max":30,"max_ap":100,"refill_min":6,"refill_max":12,"endgame_threshold_pct":20,"endgame_ap_multiplier":2.0}"#).is_err());

    let invalid_neg = ApConfig {
        initial_ap: -1,
        ..ApConfig::default()
    };
    assert!(invalid_neg.validate().is_err());
    assert_eq!(invalid_neg.initial_ap_clamped(), 0);

    let invalid_over = ApConfig {
        initial_ap: 101,
        max_ap: 100,
        ..ApConfig::default()
    };
    assert!(invalid_over.validate().is_err());
    assert_eq!(invalid_over.initial_ap_clamped(), 100);

    let valid_max = ApConfig {
        max_ap: 10_000,
        initial_ap: 10_000,
        refill_min: 100,
        refill_max: 10_000,
        endgame_threshold_pct: 20,
        endgame_ap_multiplier: 10.0,
    };
    assert!(valid_max.validate().is_ok());
    assert_eq!(valid_max.effective_bounds(true), (10_000, 1000, 10_000));

    let over_max = ApConfig {
        max_ap: 10_001,
        ..ApConfig::default()
    };
    assert!(over_max.validate().is_err());
}

#[tokio::test]
async fn custom_season_start_blocks_immediate_refill_and_tick_then_allows_subsequent() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    // 土曜 21:30 JST 開幕・Tick 60分
    {
        let mut rules = state.game_rules.write();
        rules.season_start_day = 21;
        rules.season_start_hour = 21;
        rules.season_start_minute = 30;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 5;
        ap.refill_max = 5;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_start', 'h', 20, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();

    let jst = crate::season::jst_offset();
    let start_2130 = jst.with_ymd_and_hms(2026, 11, 21, 21, 30, 0).unwrap().with_timezone(&Utc);
    let mk_start = start_2130.timestamp() / 60;
    let hk_start = (start_2130.timestamp() / 3600, start_2130.hour());

    // 開幕瞬間 21:30 は定期ティック・AP補充ともに発火しない
    assert!(state
        .execute_scheduled_tick(false, mk_start, Some(hk_start), start_2130)
        .await
        .unwrap()
        .is_none());

    // 30分後の 22:00 は 60分Tick境界ではないため発火しない
    let next_2200 = jst.with_ymd_and_hms(2026, 11, 21, 22, 0, 0).unwrap().with_timezone(&Utc);
    assert!(state
        .execute_scheduled_tick(
            false,
            next_2200.timestamp() / 60,
            Some((next_2200.timestamp() / 3600, next_2200.hour())),
            next_2200,
        )
        .await
        .unwrap()
        .is_none());

    // 60分後の 22:30 は定期ティックと同時に AP 補充が発火する
    let next_2230 = jst.with_ymd_and_hms(2026, 11, 21, 22, 30, 0).unwrap().with_timezone(&Utc);
    let tick_res = state
        .execute_scheduled_tick(
            false,
            next_2230.timestamp() / 60,
            Some((next_2230.timestamp() / 3600, next_2230.hour())),
            next_2230,
        )
        .await
        .unwrap();
    assert!(tick_res.is_some());

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 25);
}

#[tokio::test]
async fn scheduled_catchup_handles_active_grace_window_and_crossed_end_boundary() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = crate::season::SeasonSchedule::from_rules(*rules).max_ticks(1);
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_catchup', 'h', 10, 0, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 5;
        ap.refill_max = 5;
    }

    let jst = crate::season::jst_offset();
    let sat_0000 = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0005 = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0100 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0105 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0111 = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 11, 0)
        .unwrap()
        .with_timezone(&Utc);

    // 開幕瞬間 (土曜 00:00) を 00:05 から補完しようとしてもスキップされる
    assert!(state
        .execute_scheduled_tick_for_slot(
            false,
            sat_0000.timestamp() / 60,
            Some((sat_0000.timestamp() / 3600, sat_0000.hour())),
            sat_0000,
            sat_0005,
        )
        .await
        .unwrap()
        .is_none());

    // 猶予超過 (11分遅延) はスキップされる
    assert!(state
        .execute_scheduled_tick_for_slot(
            false,
            sat_0100.timestamp() / 60,
            Some((sat_0100.timestamp() / 3600, sat_0100.hour())),
            sat_0100,
            sat_0111,
        )
        .await
        .unwrap()
        .is_none());

    // 5分遅延 (土曜 01:05 に 01:00 スロットを補完) は実行され、01:00 のキーが保存される
    let mk_0100 = sat_0100.timestamp() / 60;
    let hk_0100 = (sat_0100.timestamp() / 3600, sat_0100.hour());
    let res = state
        .execute_scheduled_tick_for_slot(false, mk_0100, Some(hk_0100), sat_0100, sat_0105)
        .await
        .unwrap()
        .expect("猶予内の遅延ティックは補完実行されるべきです");
    assert_eq!(res.tick_number, 1);

    let ap_after_catchup: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_catchup, 15);
    assert_eq!(
        load_setting(&state.pool, "last_tick_minute")
            .await
            .and_then(|s| s.parse::<i64>().ok()),
        Some(mk_0100)
    );

    // 同スロットの再補完はスキップされる
    assert!(state
        .execute_scheduled_tick_for_slot(false, mk_0100, Some(hk_0100), sat_0100, sat_0105)
        .await
        .unwrap()
        .is_none());

    // 終了境界の分跨ぎ補完（月曜 00:05 時点で 月曜 00:00 境界を補完）は AP 補充なしで 1 回だけ実行される
    let mon_0000 = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mon_0005 = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mk_mon = mon_0000.timestamp() / 60;
    let hk_mon = (mon_0000.timestamp() / 3600, mon_0000.hour());
    let boundary_res = state
        .execute_scheduled_tick_for_slot(true, mk_mon, Some(hk_mon), mon_0000, mon_0005)
        .await
        .unwrap()
        .expect("分跨ぎの終了境界ティックは1回補完実行されるべきです");
    assert_eq!(boundary_res.tick_number, 696);

    let ap_after_boundary: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_boundary, 15, "終了境界補完ではAP補充されないべきです");

    // 2回目はスキップされる
    assert!(state
        .execute_scheduled_tick_for_slot(true, mk_mon, Some(hk_mon), mon_0000, mon_0005)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn endgame_ap_boost_doubles_refill_and_cap_in_last_20_percent() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 10;
        ap.refill_max = 10;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'u_endgame', 'h', 0, 95, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    // Tick 0〜7（残り30%以上）は通常上限 100 / 補充 10
    for _ in 0..7 {
        state.execute_hourly_tick(true).await.unwrap();
    }
    assert!(!state.is_endgame_ap_boost_active());
    let ap_before_boost: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_before_boost, 100);

    // Tick 8（残り20%到達）の時点から即座に補充 20 が適用されるが、AP上限 100 は変わらない
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (2, 'u_endgame_low', 'h', 0, 50, '2026-01-01T00:00:00Z')",
    )
    .execute(&state.pool)
    .await
    .unwrap();

    state.execute_hourly_tick(true).await.unwrap();
    assert!(state.is_endgame_ap_boost_active());
    let ap_at_entry: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_at_entry, 100);
    let ap_low_at_entry: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_low_at_entry, 70);

    state.execute_hourly_tick(true).await.unwrap();
    let ap_after_boost: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after_boost, 100);
    let ap_low_after_boost: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_low_after_boost, 90);

    // Tick 10（max_ticks 到達で自動凍結）時は AP 補充をスキップする
    state.execute_hourly_tick(true).await.unwrap();
    assert_eq!(state.current_phase(), SeasonPhase::Frozen);
    let ap_at_freeze: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_at_freeze, 100);
    let ap_low_at_freeze: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_low_at_freeze, 90);
}

#[tokio::test]
async fn automatic_boost_counts_manual_ticks_before_applying_configured_limit() {
    let state = AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &[1; 10000]), MapGenParams::default_with_seed(1), 1,
    );
    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = 202611;
        rules.season_months = 1;
        rules.season_start_day = 1;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 701;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }
    *state.manual_tick_offset.write() = 10;
    let schedule = state.current_schedule();
    let start = cycle_start_utc(1, schedule);
    let end = crate::season::cycle_end_utc(1, schedule);
    assert_eq!(schedule.max_ticks(1), 696);
    assert_eq!(state.tick_number_at(end), 696);

    // 到達上限は min(696 + 10, 701) = 701。残り20%に入るのは561から。
    for (tick, boost) in [(557, false), (560, false), (561, true)] {
        let now = start + chrono::Duration::hours(i64::from(tick - 10));
        assert_eq!(state.tick_number_at(now), tick);
        assert_eq!(state.is_endgame_ap_boost_active_at(now), boost);
    }
}

#[tokio::test]
async fn standard_auto_schedule_records_endgame_boost_log_once() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    // 標準自動スケジュール（phase_override=None, 60分, 48ティック, 残り20%=Tick 39で突入）
    *state.phase_override.write() = None;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    let jst = crate::season::jst_offset();
    // 土曜 00:00 JST (2026-11-21 00:00) の 39時間後 = 2026-11-22 15:00 JST (Tick 39)
    let tick39_dt = jst
        .with_ymd_and_hms(2026, 11, 22, 15, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let tick39_mk = tick39_dt.timestamp() / 60;
    let tick39_hk = (tick39_dt.timestamp() / 3600, tick39_dt.hour());
    state
        .execute_scheduled_tick(false, tick39_mk, Some(tick39_hk), tick39_dt)
        .await
        .unwrap()
        .expect("Tick 39 が実行されるべきです");

    // 40時間後 = 2026-11-22 16:00 JST (Tick 40)
    let tick40_dt = jst
        .with_ymd_and_hms(2026, 11, 22, 16, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let tick40_mk = tick40_dt.timestamp() / 60;
    let tick40_hk = (tick40_dt.timestamp() / 3600, tick40_dt.hour());
    state
        .execute_scheduled_tick(false, tick40_mk, Some(tick40_hk), tick40_dt)
        .await
        .unwrap()
        .expect("Tick 40 が実行されるべきです");

    let boost_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        boost_log_count, 1,
        "標準自動スケジュールで終盤ブースト突入ログが1件だけ記録されるべきです"
    );

    let refill_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%AP 補充を実施した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        refill_log_count, 0,
        "AP 補充のシステムメッセージは行動ログに記録されないべきです"
    );

    let boost_log_id: i64 = sqlx::query_scalar(
        "SELECT id FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let tick39_log_id: i64 = sqlx::query_scalar(
        "SELECT id FROM player_logs WHERE category = 'system' AND summary LIKE '%Tick #39 が完了した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(
        boost_log_id < tick39_log_id,
        "終盤ブースト発動ログ (id={}) は Tick #39 完了ログ (id={}) より先に記録されるべきです",
        boost_log_id,
        tick39_log_id
    );
}

#[tokio::test]
async fn scheduled_tick_ap_refill_applies_endgame_boost_immediately_at_entry_tick() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    // 残20%(Tick 80)からブースト
    state.game_rules.write().max_ticks = 100;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 79;
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 10;
        ap.refill_max = 10;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_entry', 'h', 50, 0, ?), (2, 'u_entry_cap', 'h', 95, 0, ?)")
        .bind(&now)
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    let jst = crate::season::jst_offset();
    let slot_dt = jst
        .with_ymd_and_hms(2026, 11, 21, 1, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let slot_mk = slot_dt.timestamp() / 60;
    let summary = state
        .execute_scheduled_tick(false, slot_mk, None, slot_dt)
        .await
        .unwrap()
        .expect("Tick 80 が実行されるべきです");
    assert_eq!(summary.tick_number, 80);
    assert!(state.endgame_boost_active.load(Ordering::Acquire));

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 70, "発動Tickと同時の定期AP補充には即座に2倍ブースト（補充20）が適用されるべきです");
    let ap_cap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 2")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_cap_after, 100, "終盤ブースト中でもAP上限 100 を超えないべきです");

    let boost_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤 AP ブーストが発動した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        boost_log_count, 1,
        "終盤 AP ブースト発動ログが1件記録されるべきです"
    );

    let refill_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%AP 補充を実施した%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        refill_log_count, 0,
        "AP 補充のシステムメッセージは行動ログに記録されないべきです"
    );
}

#[tokio::test]
async fn default_5min_monthly_end_boundary_executes_last_tick_and_skips_ap_refill() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    // 既定設定（5分 Tick / 8352 Tick / phase_override = None）を検証
    let rules = state.current_game_rules();
    assert_eq!(rules.tick_interval_minutes, 5);
    assert_eq!(rules.max_ticks, 8352);
    assert!(rules.validate().is_ok());

    let now_str = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_pct, created_at) VALUES (1, 'u_100_boundary', 'h', 25, 1, 1, 100, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (1, 1, '境界勢力', 1, 1, ?)",
    )
    .bind(&now_str)
    .execute(&state.pool)
    .await
    .unwrap();

    let jst = crate::season::jst_offset();
    // 月次の自然終了境界を 00:00:15 に実行した想定
    let slot_dt = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let current_dt = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 0, 15)
        .unwrap()
        .with_timezone(&Utc);
    let slot_mk = slot_dt.timestamp() / 60;

    let summary = state
        .execute_scheduled_tick_for_slot(true, slot_mk, None, slot_dt, current_dt)
        .await
        .unwrap()
        .expect("月次の終了境界ティックが実行されるべきです");
    assert_eq!(summary.tick_number, 8352);

    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(ap_after, 25, "終了境界ティックではAP補充・自動塗りをスキップするべきです");
}

#[tokio::test]
async fn refill_preserves_over_cap_ap_and_updates_random_range_in_bulk() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);

    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.refill_min = 6;
        ap.refill_max = 12;
    }

    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'over_cap', 'h', 150, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    for uid in 2..=10 {
        sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (?, ?, 'h', 20, 0, ?)")
            .bind(uid)
            .bind(format!("u_{}", uid))
            .bind(&now_str)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    // 1) ランダム範囲補充 (バッチ CASE UPDATE)
    state.execute_hourly_tick(true).await.unwrap();

    let over_ap_after_rand: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(over_ap_after_rand, 150, "上限超過ユーザーのAPは補充で減少してはいけません");

    let normal_aps: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users WHERE id >= 2 ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    for ap in &normal_aps {
        assert!((26..=32).contains(ap), "ランダム補充後のAP={}が範囲外です", ap);
    }

    // 2) 固定値補充 (単一 UPDATE)
    {
        let mut ap = state.ap_config.write();
        ap.refill_min = 5;
        ap.refill_max = 5;
    }
    state.execute_hourly_tick(true).await.unwrap();
    let over_ap_after_fixed: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(over_ap_after_fixed, 150, "固定値補充でも上限超過APは減少しないべきです");

    let normal_aps_after_fixed: Vec<i64> = sqlx::query_scalar("SELECT ap FROM users WHERE id >= 2 ORDER BY id ASC")
        .fetch_all(&state.pool)
        .await
        .unwrap();
    for (prev, next) in normal_aps.iter().zip(normal_aps_after_fixed.iter()) {
        assert_eq!(next - prev, 5, "固定値補充増加量が一致するべきです");
    }
}

#[tokio::test]
async fn fixed_active_refill_and_end_do_not_skip_a_slot_just_before_the_calendar_start() {
    use chrono::Duration;
    let state = AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]), MapGenParams::default_with_seed(1), 1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 61;
        rules.season_start_minute = 15;
        rules.max_ticks = 4;
        rules.max_ticks_auto = Some(false);
    }
    let opening = cycle_start_utc(1, state.current_schedule());
    let interval = Duration::minutes(61);
    let end = opening + interval * 2;
    for (slot, tick_number) in [(opening - interval, 1), (opening, 2), (opening + interval, 3)] {
        // 開幕前からの開催固定では、開幕時刻とその前にも定期補充がある。
        for before in [slot - Duration::milliseconds(500), slot - Duration::nanoseconds(1)] {
            assert_eq!(state.next_refill_unix_at(before), slot.timestamp());
            assert_eq!(state.season_end_unix_at(before), end.timestamp());
        }
        let tick = state.execute_scheduled_tick(false, slot.timestamp() / 60, None, slot)
            .await.unwrap().unwrap();
        assert_eq!(tick.tick_number, tick_number);
        assert_eq!(state.season_end_unix_at(slot), end.timestamp());
    }
    assert_eq!(state.next_refill_unix_at(end - Duration::nanoseconds(1)), 0);
}

#[tokio::test]
async fn manual_schedule_before_opening_keeps_the_imminent_refill_and_end_time() {
    use chrono::Duration;

    let state = AppState::new(
        test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &[1; 10000]), MapGenParams::default_with_seed(1), 1,
    );
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = 202611;
        rules.season_start_minute = 30;
        rules.tick_interval_minutes = 61;
        rules.max_ticks = 3;
    }
    let opening = cycle_start_utc(1, state.current_schedule());
    let step = Duration::minutes(61);
    let slot = opening - step;
    let end = opening + step;
    for gap in [Duration::seconds(1), Duration::milliseconds(500), Duration::nanoseconds(1)] {
        assert_eq!(state.next_refill_unix_at(slot - gap), slot.timestamp());
        assert_eq!(state.season_end_unix_at(slot - gap), end.timestamp());
    }

    // 手動開催では開幕前も同じ予定枠で実行され、実行を挟んでも終了予定は変わらない。
    let tick = state.execute_scheduled_tick(false, slot.timestamp() / 60, None, slot)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 1);
    for now in [slot, slot + Duration::milliseconds(1), opening - Duration::nanoseconds(1)] {
        assert_eq!(state.next_refill_unix_at(now), opening.timestamp());
        assert_eq!(state.season_end_unix_at(now), end.timestamp());
    }
}

#[tokio::test]
async fn next_refill_unix_at_returns_zero_before_freeze_and_outside_active() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);

    let jst = crate::season::jst_offset();

    // 1) Preparation / Frozen では 0 を返す
    let fri_prep = jst
        .with_ymd_and_hms(2026, 11, 20, 15, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let mon_frozen = jst
        .with_ymd_and_hms(2026, 12, 20, 11, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.next_refill_unix_at(fri_prep), 0);
    assert_eq!(state.next_refill_unix_at(mon_frozen), 0);

    // 2) 自然スケジュール日曜 23:05 JST（次回補充候補の月曜 00:00 JST は自然終了境界で非Active）では 0 を返す
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    let sun_2305 = jst
        .with_ymd_and_hms(2026, 11, 22, 23, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(state.next_refill_unix_at(sun_2305), 0);

    // 3) 30分 Tick / max_ticks=100 で最終凍結に到達する前の確認（毎Tick補充）
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 100;
    }
    let sat_1405 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_1430 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 30, 0)
        .unwrap()
        .with_timezone(&Utc);

    *state.manual_tick_offset.write() = 99; // 残1 (14:30で100到達凍結のため補充なし)
    assert_eq!(state.next_refill_unix_at(sat_1405), 0);

    *state.manual_tick_offset.write() = 98; // 残2 (14:30はTick 99で補充あり)
    assert_eq!(state.next_refill_unix_at(sat_1405), sat_1430.timestamp());

    *state.manual_tick_offset.write() = 97; // 残3 (14:30はTick 98で補充あり)
    assert_eq!(state.next_refill_unix_at(sat_1405), sat_1430.timestamp());
}

#[tokio::test]
async fn next_season_start_unix_at_handles_auto_prep_multi_week_manual_prep_active_and_frozen()
{
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);
    let jst = crate::season::jst_offset();

    // 標準: 土曜 00:00 JST 開幕（準備は金曜 12:00〜23:59 JST）
    {
        let mut rules = state.game_rules.write();
        rules.season_start_day = 21;
        rules.season_start_hour = 0;
        rules.season_start_minute = 0;
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 100;
    }
    *state.phase_override.write() = None;

    let fri_prep = jst
        .with_ymd_and_hms(2026, 11, 20, 18, 15, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_open = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_active = jst
        .with_ymd_and_hms(2026, 11, 21, 12, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let tue_frozen = jst
        .with_ymd_and_hms(2026, 12, 20, 10, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let next_sat_open = jst
        .with_ymd_and_hms(2026, 12, 21, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);

    // 1) 単週自動準備フェーズ: 今回の開幕時刻を返す
    assert_eq!(state.next_season_start_unix_at(fri_prep), Some(sat_open.timestamp()));
    // 2) 開催中: None
    assert_eq!(state.next_season_start_unix_at(sat_active), None);
    // 3) 自動凍結中: 次回開幕時刻を返す
    assert_eq!(
        state.next_season_start_unix_at(tue_frozen),
        Some(next_sat_open.timestamp())
    );

    // 4) 手動準備フェーズ: prep_auto_start_at が設定されていればその時刻、未設定(0)なら None
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    state
        .prep_auto_start_at
        .store(next_sat_open.timestamp(), Ordering::Release);
    assert_eq!(
        state.next_season_start_unix_at(sat_active),
        Some(next_sat_open.timestamp())
    );
    state.prep_auto_start_at.store(0, Ordering::Release);
    assert_eq!(state.next_season_start_unix_at(sat_active), None);

    // 5) 手動凍結フェーズ: None
    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    assert_eq!(state.next_season_start_unix_at(fri_prep), None);

    // 6) 複数週自動準備フェーズ: cycle_start_utc(cycle_id, schedule) を返す
    *state.phase_override.write() = None;
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.season_months = 3;
    }
    let schedule = state.current_schedule();
    assert_eq!(schedule.months, 3);
    let cycle_id = crate::season::compute_cycle_id(fri_prep, schedule);
    state.season_cycle_id.store(cycle_id, Ordering::Release);
    let expected_cycle_start = crate::season::cycle_start_utc(cycle_id, schedule).timestamp();
    assert_eq!(
        state.next_season_start_unix_at(fri_prep),
        Some(expected_cycle_start)
    );

    // 7) 複数週自動凍結（1週目途中で max_ticks 到達により早期凍結）: 翌週ではなくロールオーバー先の開幕時刻を返す
    state
        .auto_frozen_season_id
        .store(state.current_season_id(), Ordering::Release);
    let mon_week1_frozen = jst
        .with_ymd_and_hms(2026, 11, 23, 12, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let expected_rollover_start = crate::season::cycle_start_utc(
        cycle_id + 1,
        schedule,
    )
    .timestamp();
    assert_eq!(
        state.next_season_start_unix_at(mon_week1_frozen),
        Some(expected_rollover_start)
    );
}

#[tokio::test]
async fn regenerate_map_clears_last_tick_hour_and_bumps_schedule_reset_gen() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202611, 21);
    *state.phase_override.write() = Some(SeasonPhase::Active);
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.season_start_minute = 0;
    }

    let jst = crate::season::jst_offset();
    let t_1400 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r1 = state
        .execute_scheduled_tick(
            false,
            t_1400.timestamp() / 60,
            Some((t_1400.timestamp() / 3600, t_1400.hour())),
            t_1400,
        )
        .await
        .unwrap();
    assert!(r1.is_some());
    assert!(load_setting(&state.pool, "last_tick_hour").await.is_some());

    let gen_before = state.tick_schedule_reset_gen.load(Ordering::Acquire);
    state
        .regenerate_map(MapGenParams::default_with_seed(2))
        .await
        .unwrap();
    assert_eq!(
        state.tick_schedule_reset_gen.load(Ordering::Acquire),
        gen_before + 1
    );
    assert_eq!(
        load_setting(&state.pool, "last_tick_hour").await,
        None,
        "マップ再生成時は last_tick_hour が削除されるべきです"
    );

    // 固定日時のテストなので、再生成時刻も両スロットの間に合わせる。
    *state.map_regenerated_at.write() = Some(t_1400 + chrono::Duration::minutes(15));
    assert_eq!(state.current_tick_number(), 0);
    // 同一時間枠の別分 (14:30) へ開幕分を変更しても last_tick_hour に阻まれず定期補充が実行される
    {
        let mut rules = state.game_rules.write();
        rules.season_start_minute = 30;
    }
    let now_str = Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'u_regen', 'h', 10, 0, ?)")
        .bind(&now_str)
        .execute(&state.pool)
        .await
        .unwrap();
    let t_1430 = jst
        .with_ymd_and_hms(2026, 11, 21, 14, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let r2 = state
        .execute_scheduled_tick(
            false,
            t_1430.timestamp() / 60,
            Some((t_1430.timestamp() / 3600, t_1430.hour())),
            t_1430,
        )
        .await
        .unwrap();
    assert!(
        r2.is_some(),
        "マップ再生成後は同一時間バケット内でも別分スロットが実行されるべきです"
    );
    let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert!(ap_after > 10, "定期AP補充が実行されるべきです");
}

#[tokio::test]
async fn regenerate_map_publishes_the_generation_with_the_board() {
    let params = MapGenParams::default_with_seed(1);
    let state = Arc::new(AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(250, 250, &[1; 62500]), params, 1));
    let old_generation = state.map_generation.load(Ordering::Acquire);
    let reader_state = state.clone();
    let (ready, held) = tokio::sync::oneshot::channel();
    let reader = tokio::task::spawn_blocking(move || {
        let board = reader_state.board.read();
        ready.send(()).unwrap();
        // 書き手が盤面ロックに到着するまで待つ。旧盤面の読み取り中に世代だけ進まないこと。
        let start = std::time::Instant::now();
        while reader_state.board.try_read().is_some() {
            assert!(start.elapsed() < std::time::Duration::from_secs(15));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(board.width, params.width);
        assert_eq!(reader_state.map_generation.load(Ordering::Acquire), old_generation);
        assert_eq!(reader_state.current_map_params().seed, params.seed);
    });
    held.await.unwrap();
    state.regenerate_map(params.with_seed(2)).await.unwrap();
    reader.await.unwrap();
    assert_eq!(state.map_generation.load(Ordering::Acquire), old_generation + 1);
    assert_eq!(state.current_map_params().seed, 2);
}

#[tokio::test]
async fn regenerate_map_restarts_automatic_ticks_from_zero() {
    use chrono::Datelike;
    let params = MapGenParams::default_with_seed(1);
    let state = AppState::new(test_config(), init_memory_db().await.unwrap(),
        Board::from_terrain(100, 100, &[1; 10000]), params, 1);
    let start = Utc::now() - chrono::Duration::days(5);
    {
        let mut rules = state.game_rules.write();
        rules.season_origin_month = (start.year() * 100 + start.month() as i32) as _;
        rules.season_start_day = start.day() as u8;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 500;
    }
    *state.manual_tick_offset.write() = 3;
    assert!(state.current_tick_number() > 3);
    state.regenerate_map(params).await.unwrap();
    let reset = state.map_regenerated_at.read().unwrap();
    assert_eq!(load_setting(&state.pool, "map_regenerated_at").await,
        Some(reset.timestamp().to_string()));
    assert_eq!(state.tick_number_at(reset), 0);
    assert_eq!(state.actual_tick_number_at(reset), 0);

    let next = next_scheduled_tick(reset, 60, cycle_start_utc(1, state.current_schedule()));
    let previous = next - chrono::Duration::hours(1);
    assert!(state.execute_scheduled_tick(false, previous.timestamp() / 60, None, previous)
        .await.unwrap().is_none());
    let tick = state.execute_scheduled_tick(false, next.timestamp() / 60, None, next)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 1);
    assert_eq!(state.actual_tick_number_at(next), 1);
}

#[tokio::test]
async fn regenerate_and_rollover_clear_last_tick_minute_and_faction_sequence() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    state.game_rules.write().season_origin_month = 202001;
    let now = Utc::now().to_rfc3339();

    crate::db::save_setting(&state.pool, "last_tick_minute", "123456")
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (65535, 1, 'F_max', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap();

    state
        .regenerate_map(MapGenParams::default_with_seed(2))
        .await
        .unwrap();
    assert_eq!(load_setting(&state.pool, "last_tick_minute").await, None);
    let next_fid = sqlx::query("INSERT INTO factions (season_id, name, color_id, leader_user_id, created_at) VALUES (1, 'F_after_regen', 1, 1, ?)")
        .bind(&now)
        .execute(&state.pool)
        .await
        .unwrap()
        .last_insert_rowid();
    assert_eq!(next_fid, 1);

    // ロールオーバーでも last_tick_minute が削除されること
    crate::db::save_setting(&state.pool, "last_tick_minute", "234567")
        .await
        .unwrap();
    let current_target = crate::season::compute_cycle_id(Utc::now(), SeasonSchedule { origin: 2020 * 12, ..Default::default() });
    state
        .season_id
        .store(current_target.saturating_sub(1), Ordering::Release);
    state
        .season_cycle_id
        .store(current_target.saturating_sub(1), Ordering::Release);
    assert!(state.check_season_rollover().await.unwrap());
    assert_eq!(load_setting(&state.pool, "last_tick_minute").await, None);
    let reset = state.map_regenerated_at.read().unwrap();
    assert_eq!(state.tick_number_at(reset), 0);
    assert_eq!(load_setting(&state.pool, "map_regenerated_at").await, Some(reset.timestamp().to_string()));
}

#[tokio::test]
async fn check_season_rollover_persists_new_board_and_meta_atomically() {
    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let schedule = SeasonSchedule { origin: 2020 * 12, ..Default::default() };
    let (old_season, target_season) = crate::season::tests::rollover_cycles(schedule);
    let state = AppState::new(test_config(), pool, board, params, old_season);
    state.game_rules.write().season_origin_month = 202001;
    state.game_rules.write().max_ticks = schedule.max_ticks(old_season);
    let rules = state.current_game_rules();
    crate::db::save_setting(&state.pool, "game_rules", &serde_json::to_string(&rules).unwrap())
        .await
        .unwrap();
    state.capture_timelapse_frame(0).await.unwrap();

    // ロールオーバー前はターゲットシーズンの盤面・メタデータが DB に存在しない
    let before_meta: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM season_map_meta WHERE season_id = ?")
            .bind(target_season)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(before_meta, 0);

    let rolled = state.check_season_rollover().await.unwrap();
    assert!(rolled);
    assert_eq!(state.current_season_id(), target_season);

    let expected = schedule.max_ticks(target_season);
    assert_eq!(state.current_game_rules().max_ticks, expected);
    assert_eq!(crate::db::load_game_rules(&state.pool).await.unwrap().max_ticks, expected);
    let archive: (i64, i64, i64) = sqlx::query_as(
        "SELECT season_number, start_unix, end_unix FROM timelapse_archives WHERE season_id = ? AND retained = 1",
    )
    .bind(old_season)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(archive, (
        old_season,
        crate::season::cycle_start_utc(old_season, schedule).timestamp(),
        crate::season::cycle_end_utc(old_season, schedule).timestamp(),
    ));

    // 単一トランザクションで新盤面・メタデータ・last_active_season_id が整合保存されていること
    let after_meta: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM season_map_meta WHERE season_id = ?")
            .bind(target_season)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let after_chunks: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chunks WHERE season_id = ?")
            .bind(target_season)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    let saved_sid = load_setting_strict(&state.pool, "last_active_season_id")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_meta, 1);
    assert!(after_chunks > 0);
    assert_eq!(saved_sid, target_season.to_string());
}

#[tokio::test]
async fn release_preparation_override_if_due_transitions_to_active_at_scheduled_start() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202610, 28);

    // 土曜 21:30 JST 開幕スケジュール
    {
        let mut rules = state.game_rules.write();
        rules.season_start_day = 28;
        rules.season_start_hour = 21;
        rules.season_start_minute = 30;
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 48;
    }
    let jst = crate::season::jst_offset();
    let sat_2129 = jst
        .with_ymd_and_hms(2026, 11, 28, 21, 29, 59)
        .unwrap()
        .with_timezone(&Utc);
    let sat_2130 = jst
        .with_ymd_and_hms(2026, 11, 28, 21, 30, 0)
        .unwrap()
        .with_timezone(&Utc);
    let schedule = state.current_schedule();
    let due_ts = crate::season::next_season_start_utc(sat_2129, schedule).timestamp();
    assert_eq!(due_ts, sat_2130.timestamp());

    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    state.prep_auto_start_at.store(due_ts, Ordering::Release);
    crate::db::save_setting(&state.pool, "phase_override", "preparation")
        .await
        .unwrap();
    crate::db::save_setting(&state.pool, "prep_auto_start_at", &due_ts.to_string())
        .await
        .unwrap();

    // 開幕時刻未満では解除されない
    assert!(!state
        .release_preparation_override_if_due(sat_2129)
        .await
        .unwrap());
    assert_eq!(state.phase_at(sat_2129), SeasonPhase::Preparation);
    assert_eq!(state.current_prep_auto_start_at(), Some(due_ts));

    // 開幕時刻到達で解除され Active へ移行 + DB / ログ / tick_sync 配信が行われる
    let mut bcast_rx = state.broadcast_tx.subscribe();
    assert!(state
        .release_preparation_override_if_due(sat_2130)
        .await
        .unwrap());
    assert!(state.phase_override.read().is_none());
    assert_eq!(state.prep_auto_start_at.load(Ordering::Acquire), 0);
    assert_eq!(state.current_prep_auto_start_at(), None);
    assert_eq!(state.phase_at(sat_2130), SeasonPhase::Active);
    assert_eq!(
        crate::db::load_setting(&state.pool, "phase_override").await,
        None
    );
    assert_eq!(
        crate::db::load_setting(&state.pool, "prep_auto_start_at").await,
        None
    );
    let expected_cycle = crate::season::compute_cycle_id(sat_2130, schedule);
    assert_eq!(state.current_cycle_id(), expected_cycle);
    assert_eq!(
        crate::db::load_setting(&state.pool, "last_active_cycle_id").await,
        Some(expected_cycle.to_string())
    );

    let log_summary: String = sqlx::query_scalar(
        "SELECT summary FROM player_logs WHERE season_id = 1 ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_summary, "開催フェーズへ移行した");

    let frame = bcast_rx
        .try_recv()
        .expect("自動開幕時に tick_sync がブロードキャストされるべきです");
    assert_eq!(frame.first(), Some(&crate::protocol::OP_SERVER_TICK_SYNC));
    assert_eq!(frame.get(1), Some(&SeasonPhase::Active.as_u8()));
}

#[tokio::test]
async fn release_preparation_override_syncs_cycle_id_across_prep_boundary_without_rollover() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let jst = crate::season::jst_offset();

    // 2週目: 金曜 10:00 JST (土曜 00:00 JST 開幕の 14 時間前 = 準備境界 12:00 の前) は cycle_id = 1
    let fri_1000 = jst
        .with_ymd_and_hms(2026, 11, 27, 10, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sat_0000 = jst
        .with_ymd_and_hms(2026, 11, 28, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let sched = SeasonSchedule {origin: 2026 * 12 + 9, start_day: 28, ..Default::default()};
    let cycle_before = crate::season::compute_cycle_id(fri_1000, sched);
    let cycle_at_start = crate::season::compute_cycle_id(sat_0000, sched);
    assert!(
        cycle_at_start > cycle_before,
        "準備境界を跨ぐと cycle_id が進む前提"
    );

    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202610, 28);
    state.season_cycle_id.store(cycle_before, Ordering::Release);
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    let due_ts = crate::season::next_season_start_utc(fri_1000, sched).timestamp();
    assert_eq!(due_ts, sat_0000.timestamp());
    state.prep_auto_start_at.store(due_ts, Ordering::Release);

    // 開幕時刻 (土曜 00:00 JST) に解除された際、season_cycle_id も同期されるためロールオーバーは暴発しない
    assert!(state
        .release_preparation_override_if_due(sat_0000)
        .await
        .unwrap());
    assert_eq!(state.current_cycle_id(), cycle_at_start);
    assert_eq!(state.current_season_id(), 1);
}

#[tokio::test]
async fn release_preparation_override_multi_week_across_cycles_does_not_auto_freeze_or_boost() {
    use chrono::TimeZone;

    let pool = init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config(), pool, board, params, 1);
    super::helpers::set_calendar(&state, 202609, 28);

    // 複数週スケジュール（30分 × 480 Tick = 10日間）
    {
        let mut rules = state.game_rules.write();
        rules.season_start_day = 28; // 土曜 00:00 JST
        rules.season_start_hour = 0;
        rules.season_start_minute = 0;
        rules.tick_interval_minutes = 30;
        rules.max_ticks = 480;
    }
    let schedule = state.current_schedule();
    let jst = crate::season::jst_offset();
    // 旧サイクル (cycle_id) 時点から 2 週後の土曜 00:00 JST（旧サイクル基準だと 14 日経過 >= 10 日で max_ticks 超過）
    let old_sat = jst
        .with_ymd_and_hms(2026, 9, 28, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let target_sat = jst
        .with_ymd_and_hms(2026, 11, 28, 0, 0, 0)
        .unwrap()
        .with_timezone(&Utc);
    let old_cycle = crate::season::compute_cycle_id(old_sat, schedule);
    let target_cycle = crate::season::compute_cycle_id(target_sat, schedule);
    assert!(target_cycle > old_cycle);

    state.season_cycle_id.store(old_cycle, Ordering::Release);
    *state.phase_override.write() = Some(SeasonPhase::Preparation);
    state
        .prep_auto_start_at
        .store(target_sat.timestamp(), Ordering::Release);

    assert!(state
        .release_preparation_override_if_due(target_sat)
        .await
        .unwrap());

    // 同期後のサイクル基準で Tick 0 開始となり、即座の自動凍結や誤ブーストが発動しないこと
    assert_eq!(state.current_cycle_id(), target_cycle);
    assert_eq!(state.phase_at(target_sat), SeasonPhase::Active);
    assert_eq!(state.tick_number_at(target_sat), 0);
    assert_eq!(state.auto_frozen_season_id.load(Ordering::Acquire), 0);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
    assert_eq!(
        crate::db::load_setting(&state.pool, "auto_frozen_season_id").await,
        Some("0".to_string())
    );
}

#[tokio::test]
async fn check_season_rollover_inherits_map_params_derives_seed_and_emits_map_params() {
    let pool = init_memory_db().await.unwrap();
    let custom_params = MapGenParams {
        width: 500, height: 500,
        land_ratio_pct: 45,
        continent_ratio_pct: 65,
        max_island_count: Some(6),
        max_lake_count: Some(3),
        max_lake_area_pct: 12,
        seed: 1,
    };
    let board = Board::from_terrain(500, 500, &vec![1u8; 500 * 500]);
    let target_season = crate::season::compute_cycle_id(Utc::now(), SeasonSchedule { origin: 2020 * 12, ..Default::default() }).max(2);
    let old_season = target_season - 1;
    let state = AppState::new(test_config(), pool, board, custom_params, old_season);
    state.game_rules.write().season_origin_month = 202001;

    let mut bcast_rx = state.broadcast_tx.subscribe();
    let rolled = state.check_season_rollover().await.unwrap();
    assert!(rolled);
    assert_eq!(state.current_season_id(), target_season);

    let expected_seed = derive_season_seed(1, target_season);
    let applied = state.current_map_params();
    assert_eq!(applied.width, 500);
    assert_eq!(applied.height, 500);
    assert_eq!(applied.land_ratio_pct, 45);
    assert_eq!(applied.continent_ratio_pct, 65);
    assert_eq!(applied.max_island_count, Some(6));
    assert_eq!(applied.max_lake_count, Some(3));
    assert_eq!(applied.max_lake_area_pct, 12);
    assert_eq!(applied.seed, expected_seed);
    assert_ne!(applied.seed, 1);

    let mut found_map_params = None;
    while let Ok(frame) = bcast_rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "season_reset" && ev["season_id"] == target_season {
                found_map_params = Some(ev["map_params"].clone());
            }
        }
    }
    let mp_ev = found_map_params.expect("season_reset イベントに map_params が含まれるべきです");
    assert_eq!(mp_ev["width"], 500);
    assert_eq!(mp_ev["height"], 500);
    assert_eq!(mp_ev["land_ratio_pct"], 45);
    assert_eq!(mp_ev["continent_ratio_pct"], 65);
    assert_eq!(mp_ev["max_lake_count"], 3);
    assert_eq!(mp_ev["max_lake_area_pct"], 12);
    assert_eq!(mp_ev["seed"], expected_seed);
}

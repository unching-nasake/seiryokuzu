use super::super::router::*;
use super::super::startup::*;
use super::super::tasks::*;
use super::{temp_bootstrap_config, test_config_with_origins};
use crate::board::Board;
use crate::config::Config;
use crate::db;
use crate::map_gen::MapGenParams;
use crate::season::{self, SeasonPhase, SeasonSchedule};
use crate::state::AppState;
use chrono::Utc;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[tokio::test]
async fn load_setting_strict_distinguishes_missing_present_and_db_error() {
    let pool = db::init_memory_db().await.unwrap();

    // 未設定キーは Ok(None)
    assert_eq!(
        db::load_setting_strict(&pool, "missing_key").await.unwrap(),
        None
    );

    // 保存済みキーは Ok(Some(...))
    db::save_setting(&pool, "test_key", "42").await.unwrap();
    assert_eq!(
        db::load_setting_strict(&pool, "test_key").await.unwrap(),
        Some("42".to_string())
    );

    // DB 接続プールクローズ後は Err(_) を返す
    pool.close().await;
    assert!(db::load_setting_strict(&pool, "test_key").await.is_err());
}
#[test]
fn parse_hour_key_validates_hour_range() {
    assert_eq!(parse_hour_key("12345:0"), Some((12345, 0)));
    assert_eq!(parse_hour_key(" 12345:23 "), Some((12345, 23)));
    assert_eq!(parse_hour_key("12345:24"), None);
    assert_eq!(parse_hour_key("12345:99"), None);
    assert_eq!(parse_hour_key("invalid"), None);
}
#[test]
fn parse_positive_and_non_negative_i64_validate_bounds() {
    assert_eq!(parse_positive_i64("1"), Some(1));
    assert_eq!(parse_positive_i64(" 42 "), Some(42));
    assert_eq!(parse_positive_i64("0"), None);
    assert_eq!(parse_positive_i64("-1"), None);
    assert_eq!(parse_positive_i64("abc"), None);

    assert_eq!(parse_non_negative_i64("0"), Some(0));
    assert_eq!(parse_non_negative_i64(" 7 "), Some(7));
    assert_eq!(parse_non_negative_i64("-1"), None);
    assert_eq!(parse_non_negative_i64("abc"), None);
}
#[test]
fn resolve_startup_season_handles_missing_season_id_rollover_and_clock_rollback() {
    // 完全な新規DB（両方未設定）はシーズン1・wall_cycle_idで初回起動となる
    assert_eq!(
        resolve_startup_season(None, None, 5, None).unwrap(),
        StartupSeasonResolution {
            season_id: 1,
            season_cycle_id: 5,
            is_resumed_existing_season: false,
            rollover_deferred: false,
        }
    );

    // last_active_season_id だけ欠損して last_active_cycle_id が残っている場合は既存DBの破損として起動拒否
    assert!(resolve_startup_season(None, Some(2), 5, None).is_err());

    // 同一サイクル内の再起動は既存シーズン継続となる
    assert_eq!(
        resolve_startup_season(Some(3), Some(5), 5, None).unwrap(),
        StartupSeasonResolution {
            season_id: 3,
            season_cycle_id: 5,
            is_resumed_existing_season: true,
            rollover_deferred: false,
        }
    );

    // 手動フェーズ固定中かつ未凍結なら旧シーズンを継続する
    assert_eq!(
        resolve_startup_season(Some(3), Some(5), 6, Some(SeasonPhase::Active)).unwrap(),
        StartupSeasonResolution {
            season_id: 3,
            season_cycle_id: 5,
            is_resumed_existing_season: true,
            rollover_deferred: true,
        }
    );

    // 手動フェーズ固定中は自動凍結済みでも結果発表を維持しロールオーバーを保留する
    assert_eq!(
        resolve_startup_season(Some(3), Some(5), 7, Some(SeasonPhase::Active)).unwrap(),
        StartupSeasonResolution {
            season_id: 3,
            season_cycle_id: 5,
            is_resumed_existing_season: true,
            rollover_deferred: true,
        }
    );

    // 自動判定（phase_override = None）でサイクル超過時は差分だけシーズン番号を進める
    assert_eq!(
        resolve_startup_season(Some(3), Some(5), 7, None).unwrap(),
        StartupSeasonResolution {
            season_id: 5,
            season_cycle_id: 7,
            is_resumed_existing_season: false,
            rollover_deferred: false,
        }
    );

    // 記録済みサイクルが現在より未来なら起動エラーとなる
    assert!(resolve_startup_season(Some(3), None, 7, None).is_err());
    assert!(resolve_startup_season(Some(3), Some(8), 7, None).is_err());
}

#[tokio::test]
async fn has_persistent_db_data_detects_timelapse_diplomacy_tables() {
    for sql in [
        "INSERT INTO timelapse_diplomacy_snapshots (season_id, frame_id, state_json) VALUES (1, 1, '{}')",
        "INSERT INTO timelapse_events (season_id, tick_number, kind, payload_json, created_at) VALUES (1, 1, 'war_declared', '{}', '2026')",
    ] {
        let pool = crate::db::init_memory_db().await.unwrap();
        assert!(!has_persistent_db_data(&pool).await.unwrap());
        sqlx::query(sql).execute(&pool).await.unwrap();
        assert!(has_persistent_db_data(&pool).await.unwrap());
    }
}
#[tokio::test]
async fn reconcile_startup_endgame_boost_handles_entry_and_exit() {
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config_with_origins(vec![]), pool, board, params, 1);

    // 1) saved=false で実状態が終盤ブースト帯なら "1" 永続化・ログ記録・フラグ true
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 8;
    {
        let mut rules = state.game_rules.write();
        rules.max_ticks = 10;
    }
    {
        let mut ap = state.ap_config.write();
        ap.max_ap = 100;
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }
    let promoted = reconcile_startup_endgame_boost(&state, Some(false), Utc::now())
        .await
        .unwrap();
    assert!(promoted);
    assert!(state.endgame_boost_active.load(Ordering::Acquire));
    assert_eq!(
        db::load_setting(&state.pool, "endgame_boost_active")
            .await
            .as_deref(),
        Some("1")
    );
    let log_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE category = 'system' AND summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(log_cnt, 1);

    // 2) saved=true で非終盤 Active 再開なら "0" 永続化・フラグ false
    *state.manual_tick_offset.write() = 2;

    let demoted = reconcile_startup_endgame_boost(&state, Some(true), Utc::now())
        .await
        .unwrap();
    assert!(!demoted);
    assert!(!state.endgame_boost_active.load(Ordering::Acquire));
    assert_eq!(
        db::load_setting(&state.pool, "endgame_boost_active")
            .await
            .as_deref(),
        Some("0")
    );
}

#[tokio::test]
async fn startup_does_not_activate_boost_at_or_after_the_last_custom_tick() {
    let state = AppState::new(
        test_config_with_origins(vec![]),
        db::init_memory_db().await.unwrap(),
        Board::from_terrain(50, 50, &[1; 2500]),
        MapGenParams::default_with_seed(1),
        1,
    );
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 5;
        rules.max_ticks_auto = Some(false);
        rules.max_ticks = 3;
    }
    {
        let mut ap = state.ap_config.write();
        ap.endgame_threshold_pct = 20;
        ap.endgame_ap_multiplier = 2.0;
    }
    let start = season::cycle_start_utc(1, state.current_schedule());
    let last = start + chrono::Duration::minutes(15);
    // 補充可能なTickでは終盤に入らず、最終枠と補完猶予切れのどちらも補充はない。
    assert!(!state.is_endgame_ap_boost_active_at(last - chrono::Duration::seconds(1)));
    for now in [last, last + chrono::Duration::minutes(11)] {
        assert_eq!(state.phase_at(now), SeasonPhase::Active);
        db::save_setting(&state.pool, "endgame_boost_active", "0").await.unwrap();
        let active = reconcile_startup_endgame_boost(&state, Some(false), now).await.unwrap();
        assert!(!active);
        assert!(!state.is_endgame_ap_boost_active_at(now));
        assert!(!state.endgame_boost_active.load(Ordering::Acquire));
        assert_eq!(
            db::load_setting(&state.pool, "endgame_boost_active").await.as_deref(),
            Some("0"),
        );
    }
    let logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(logs, 0);
}

#[tokio::test]
async fn advance_server_boot_epoch_is_monotonic_and_creates_version_gap() {
    let pool = db::init_memory_db().await.unwrap();
    let e1 = advance_server_boot_epoch(&pool).await.unwrap();
    let e2 = advance_server_boot_epoch(&pool).await.unwrap();
    let e3 = advance_server_boot_epoch(&pool).await.unwrap();
    assert_eq!((e1, e2, e3), (1, 2, 3));

    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config_with_origins(vec![]), pool.clone(), board, params, 1);

    state.init_snapshot_version_for_boot(e1);
    let (_, ver_after_updates) = state.bump_board_version_n(10_000);
    state.init_snapshot_version_for_boot(e2);
    let (ver_after_restart, _) = state.bump_board_version_n(1);

    assert!(
        ver_after_restart > ver_after_updates + 1,
        "再起動後の盤面バージョンは旧起動での通常更新より厳密に大きくギャップが生じるべきです: prev={}, next={}",
        ver_after_updates,
        ver_after_restart
    );

    // 不正値が入っている場合はエラーで停止する
    db::save_setting(&pool, "server_boot_epoch", "0")
        .await
        .unwrap();
    assert!(advance_server_boot_epoch(&pool).await.is_err());
}
#[tokio::test]
async fn reconcile_startup_phase_transition_backfills_missed_logs_without_duplicates() {
    use chrono::TimeZone;

    let jst = season::jst_offset();
    let pool = db::init_memory_db().await.unwrap();
    let params = MapGenParams::default_with_seed(1);
    let board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
    let state = AppState::new(test_config_with_origins(vec![]), pool.clone(), board, params, 1);

    state.game_rules.write().season_origin_month = 202611;
    state.game_rules.write().season_start_day = 21;
    // 1. Preparation -> Active 跨ぎ再起動で「開催フェーズへ移行した」が 1 件記録され last_synced_phase が更新される
    let sat_active = jst
        .with_ymd_and_hms(2026, 11, 21, 0, 5, 0)
        .unwrap()
        .with_timezone(&Utc);
    let rec1 = reconcile_startup_phase_transition(
        &state,
        Some((1, SeasonPhase::Preparation)),
        None,
        None,
        sat_active,
    )
    .await
    .unwrap();
    assert!(rec1);
    assert_eq!(
        db::load_setting(&pool, "last_synced_phase").await.as_deref(),
        Some("1:active")
    );
    let active_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_cnt, 1);

    // 2. 変化なし再起動ではログが増えない
    let rec2 = reconcile_startup_phase_transition(
        &state,
        Some((1, SeasonPhase::Active)),
        None,
        None,
        sat_active,
    )
    .await
    .unwrap();
    assert!(!rec2);
    let active_cnt_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 開催'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_cnt_after, 1);

    // 3. 60分/696Tick の未実行終了境界 Active -> Frozen では task2 に委譲し二重ログを抑止する
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 60;
        rules.max_ticks = 696;
    }
    let mon_frozen = jst
        .with_ymd_and_hms(2026, 12, 20, 0, 2, 0)
        .unwrap()
        .with_timezone(&Utc);
    let rec3 = reconcile_startup_phase_transition(
        &state,
        Some((1, SeasonPhase::Active)),
        None,
        None,
        mon_frozen,
    )
    .await
    .unwrap();
    assert!(!rec3);
    let frozen_cnt_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 凍結（結果発表）'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(frozen_cnt_before, 0);

    // 3b. 30分/1392Tick の未実行終了境界 Active -> Frozen（月曜 02:02 JST）も同様に task2 へ委譲し二重ログを抑止する
    {
        let mut rules = state.game_rules.write();
        rules.tick_interval_minutes = 30;
        rules.season_start_hour = 2;
        rules.max_ticks = 1392;
    }
    let mon_0202_frozen = jst
        .with_ymd_and_hms(2026, 12, 20, 2, 2, 0)
        .unwrap()
        .with_timezone(&Utc);
    let rec3b = reconcile_startup_phase_transition(
        &state,
        Some((1, SeasonPhase::Active)),
        None,
        None,
        mon_0202_frozen,
    )
    .await
    .unwrap();
    assert!(!rec3b);
    let frozen_cnt_before_3b: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 凍結（結果発表）'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(frozen_cnt_before_3b, 0);

    // 4. 終了境界ティック実行済みでの Active -> Frozen 跨ぎ再起動では「凍結（結果発表）フェーズへ移行した」が補完される
    let mon_0200_mk = jst
        .with_ymd_and_hms(2026, 12, 20, 2, 0, 0)
        .unwrap()
        .with_timezone(&Utc)
        .timestamp()
        / 60;
    let rec4 = reconcile_startup_phase_transition(
        &state,
        Some((1, SeasonPhase::Active)),
        Some(mon_0200_mk),
        None,
        mon_0202_frozen,
    )
    .await
    .unwrap();
    assert!(rec4);
    assert_eq!(
        db::load_setting(&pool, "last_synced_phase").await.as_deref(),
        Some("1:frozen")
    );
    let frozen_cnt_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE season_id = 1 AND summary = 'フェーズ移行 → 凍結（結果発表）'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(frozen_cnt_after, 1);
}
fn find_first_land_cell(board: &Board) -> (usize, usize) {
    for y in 0..board.width {
        for x in 0..board.width {
            if board.cells[board.idx(x, y)].is_land() {
                return (x, y);
            }
        }
    }
    panic!("陸地セルが見つかりません");
}
#[tokio::test]
async fn bootstrap_server_fresh_boot_initializes_db_and_board() {
    let (temp_dir, cfg) = temp_bootstrap_config("fresh");
    let ctx = bootstrap_server(cfg).await.expect("初回起動が成功すること");

    assert!(!ctx.is_resumed_existing_season);
    assert!(ctx.state.current_season_id() > 0);
    assert_eq!(
        db::load_setting_strict(&ctx.state.pool, "last_active_season_id")
            .await
            .unwrap()
            .as_deref(),
        Some(ctx.state.current_season_id().to_string().as_str())
    );
    assert_eq!(
        db::load_setting_strict(&ctx.state.pool, "server_boot_epoch")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );
    let tl_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_frames WHERE season_id = ? AND tick_number = 0",
    )
    .bind(ctx.state.current_season_id())
    .fetch_one(&ctx.state.pool)
    .await
    .unwrap();
    assert_eq!(tl_count, 1);

    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_and_reopen_preserves_single_initial_timelapse_frame() {
    let (temp_dir, cfg) = temp_bootstrap_config("reopen_initial_tl");
    let ctx1 = bootstrap_server(cfg.clone()).await.expect("初回起動が成功すること");
    let season_id = ctx1.state.current_season_id();
    let count1: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_frames WHERE season_id = ? AND tick_number = 0",
    )
    .bind(season_id)
    .fetch_one(&ctx1.state.pool)
    .await
    .unwrap();
    assert_eq!(count1, 1);

    // 異常終了・再オープン相当としてプールを閉じて再起動しても初期フレームは一度だけ残る
    ctx1.state.pool.close().await;
    drop(ctx1);
    let ctx2 = bootstrap_server(cfg.clone()).await.expect("再オープンが成功すること");
    assert!(ctx2.is_resumed_existing_season);
    assert_eq!(ctx2.state.current_season_id(), season_id);
    let count2: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM timelapse_frames WHERE season_id = ? AND tick_number = 0",
    )
    .bind(season_id)
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(count2, 1);

    // 後続撮影を追加して再オープンしても初期フレームは重複せず1件のまま維持される
    ctx2.state.capture_timelapse_frame(1).await.unwrap();
    ctx2.state.pool.close().await;
    drop(ctx2);
    let ctx3 = bootstrap_server(cfg).await.expect("2回目の再オープンが成功すること");
    let ticks: Vec<i64> = sqlx::query_scalar(
        "SELECT tick_number FROM timelapse_frames WHERE season_id = ? ORDER BY id ASC",
    )
    .bind(season_id)
    .fetch_all(&ctx3.state.pool)
    .await
    .unwrap();
    assert_eq!(ticks, vec![0, 1]);

    ctx3.state.pool.close().await;
    drop(ctx3);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn custom_limit_freezes_on_the_fourth_slot_after_board_creation() {
    let (dir, cfg) = temp_bootstrap_config("created_tick_limit");
    let pool = db::init_db(&cfg.db_path).await.unwrap();
    let mut rules = db::load_game_rules(&pool).await.unwrap();
    rules.season_origin_month = 202611;
    rules.season_months = 1;
    rules.season_start_day = 1;
    rules.season_start_hour = 0;
    rules.season_start_minute = 0;
    rules.tick_interval_minutes = 60;
    let schedule = SeasonSchedule::from_rules(rules);
    rules.max_ticks = schedule.max_ticks(1);
    db::save_setting(&pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    pool.close().await;

    let start = season::cycle_start_utc(1, schedule);
    let created = start + chrono::Duration::hours(10);
    let end = start + chrono::Duration::hours(14);
    let ctx = bootstrap_server_with_clock(cfg.clone(), || created).await.unwrap();
    assert_eq!(ctx.state.tick_number_at(created), 0);
    rules.max_ticks = 4;
    crate::api::apply_rules_config_change_with_clock(&ctx.state, rules, move || created).await.unwrap();
    assert_eq!(db::load_game_rules(&ctx.state.pool).await.unwrap().max_ticks, 4);
    assert_eq!(ctx.state.season_end_unix_at(created), end.timestamp());
    ctx.state.pool.close().await;
    drop(ctx);

    let before = end - chrono::Duration::minutes(1);
    let ctx = bootstrap_server_with_clock(cfg, || before).await.unwrap();
    assert_eq!(ctx.state.tick_number_at(before), 3);
    assert_eq!(ctx.state.phase_at(before), SeasonPhase::Active);
    assert_eq!(ctx.state.season_end_unix_at(before), end.timestamp());
    let tick = ctx.state.execute_scheduled_tick(false, end.timestamp() / 60, None, end)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 4);
    assert_eq!(ctx.state.phase_at(end), SeasonPhase::Frozen);
    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(dir);
}

async fn regenerated_season(
    label: &str,
) -> (PathBuf, Config, Arc<AppState>, chrono::DateTime<Utc>, chrono::DateTime<Utc>) {
    let (dir, cfg) = temp_bootstrap_config(label);
    let pool = db::init_db(&cfg.db_path).await.unwrap();
    let mut rules = db::load_game_rules(&pool).await.unwrap();
    rules.season_origin_month = 202611;
    rules.season_months = 1;
    rules.season_start_day = 1;
    rules.tick_interval_minutes = 60;
    let schedule = SeasonSchedule::from_rules(rules);
    rules.max_ticks = schedule.max_ticks(1);
    let end = season::cycle_end_utc(1, schedule);
    let reset = end - chrono::Duration::hours(350);
    db::save_setting(&pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    pool.close().await;

    let created = reset - chrono::Duration::hours(2);
    let fresh = bootstrap_server_with_clock(cfg.clone(), || created).await.unwrap();
    assert_eq!(fresh.state.tick_number_at(created), 0);
    fresh.state.pool.close().await;
    drop(fresh);
    let state = bootstrap_server_with_clock(cfg.clone(), || reset).await.unwrap().state;
    assert_eq!(state.tick_number_at(reset), 2);
    state.regenerate_map_with_clock(MapGenParams::default_with_seed(2), false, || reset)
        .await.unwrap();
    assert_eq!(state.tick_number_at(reset), 0);
    (dir, cfg, state, reset, end)
}
#[tokio::test]
async fn bootstrap_server_preserves_manual_ticks_at_regenerated_map_boundary() {
    let (dir, cfg, state, reset, end) = regenerated_season("manual_boundary").await;
    let before = end - chrono::Duration::minutes(1);
    for expected in [350, 351] {
        let tick = state.execute_manual_tick_with_clock(|| before).await.unwrap();
        assert_eq!(tick.tick_number, expected);
    }
    assert_eq!(state.tick_number_at(end), 352);
    assert_eq!(state.actual_tick_number_at(end), 352);
    state.pool.close().await;

    let resumed = bootstrap_server_with_clock(cfg, || before).await.unwrap();
    assert!(resumed.is_resumed_existing_season);
    let state = resumed.state;
    assert_eq!(*state.map_regenerated_at.read(), Some(reset));
    assert_eq!(state.tick_number_at(before), 351);
    let tick = state.execute_scheduled_tick(true, end.timestamp() / 60, None, end)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 352);
    assert_eq!(state.tick_number_at(end), state.actual_tick_number_at(end));
    let frame: i64 = sqlx::query_scalar("SELECT tick_number FROM timelapse_frames ORDER BY id DESC LIMIT 1")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(frame, 352);
    let logs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM player_logs WHERE summary LIKE 'T#352 完了%'")
        .fetch_one(&state.pool).await.unwrap();
    assert_eq!(logs, 1);

    *state.phase_override.write() = Some(SeasonPhase::Frozen);
    assert_eq!(state.tick_number_at(end), 2);
    *state.phase_override.write() = None;
    *state.map_regenerated_at.write() = None;
    assert_eq!(state.tick_number_at(end), 696);
    assert_eq!(state.actual_tick_number_at(end), 696);
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(dir);
}
#[tokio::test]
async fn boost_from_tick_zero_is_consistent_across_map_resets_and_restart() {
    async fn boost_status(state: &AppState, now: chrono::DateTime<Utc>) -> (bool, Option<String>) {
        assert_eq!(state.tick_number_at(now), 0);
        assert!(state.is_endgame_ap_boost_active_at(now));
        (
            state.endgame_boost_active.load(Ordering::Acquire),
            db::load_setting(&state.pool, "endgame_boost_active").await,
        )
    }
    let (dir, cfg) = temp_bootstrap_config("tick_zero_boost");
    let ap = crate::state::ApConfig {
        endgame_threshold_pct: 100,
        endgame_ap_multiplier: 2.0,
        ..Default::default()
    };
    let active = |cycle| season::cycle_start_utc(cycle, SeasonSchedule::default())
        + chrono::Duration::hours(2);
    let state = bootstrap_server_with_clock(cfg.clone(), || active(1)).await.unwrap().state;
    *state.ap_config.write() = ap;
    db::save_setting(&state.pool, "ap_config", &serde_json::to_string(&ap).unwrap()).await.unwrap();
    reconcile_startup_endgame_boost(&state, Some(false), active(1)).await.unwrap();
    let before_reset = boost_status(&state, active(1)).await;
    state.regenerate_map_with_clock(state.current_map_params().with_seed(2), false, || active(1))
        .await.unwrap();
    let regenerated = boost_status(&state, active(1)).await;
    let next = chrono::DateTime::from_timestamp(state.next_refill_unix_at(active(1)), 0).unwrap();
    state.execute_scheduled_tick(false, next.timestamp() / 60, None, next)
        .await.unwrap().unwrap();

    assert!(state.check_season_rollover_with_clock(|| active(2)).await.unwrap());
    let rolled = boost_status(&state, active(2)).await;
    state.pool.close().await;
    let state = bootstrap_server_with_clock(cfg.clone(), || active(3)).await.unwrap().state;
    let rolled_at_startup = boost_status(&state, active(3)).await;
    state.pool.close().await;
    let state = bootstrap_server_with_clock(cfg, || active(3)).await.unwrap().state;
    let resumed = boost_status(&state, active(3)).await;
    // 初期状態から有効なため、最初の補充や再起動は発動の契機にならない。
    let logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM player_logs WHERE summary LIKE '%終盤APブースト発動%'",
    )
    .fetch_one(&state.pool)
    .await
    .unwrap();
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(logs, 0);
    assert_eq!(before_reset, (true, Some("1".to_string())));
    assert_eq!(regenerated, before_reset);
    assert_eq!(rolled, before_reset);
    assert_eq!(rolled_at_startup, before_reset);
    assert_eq!(resumed, before_reset);
}

#[tokio::test]
async fn bootstrap_server_restores_regenerated_map_boost_and_refill() {
    let (dir, cfg, state, reset, end) = regenerated_season("map_boost").await;
    let ap = crate::state::ApConfig {
        initial_ap: 0, max_ap: 100, refill_min: 10, refill_max: 10,
        endgame_threshold_pct: 20, endgame_ap_multiplier: 2.0,
    };
    *state.ap_config.write() = ap;
    db::save_setting(&state.pool, "ap_config", &serde_json::to_string(&ap).unwrap()).await.unwrap();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at)
                 VALUES (1, 'boost', 'hash', 0, 0, ?)")
        .bind(reset.to_rfc3339()).execute(&state.pool).await.unwrap();

    let entry = reset + chrono::Duration::hours(280);
    let before = entry - chrono::Duration::hours(1);
    assert_eq!(state.season_end_unix_at(entry), end.timestamp());
    assert!(!state.is_endgame_ap_boost_active_at(before));
    assert!(state.is_endgame_ap_boost_active_at(entry));

    // 設定上限の方が早い場合と、開催固定で暦の制限を受けない場合。
    state.game_rules.write().max_ticks = 100;
    assert!(!state.is_endgame_ap_boost_active_at(reset + chrono::Duration::hours(79)));
    assert!(state.is_endgame_ap_boost_active_at(reset + chrono::Duration::hours(80)));
    state.game_rules.write().max_ticks = 696;
    *state.phase_override.write() = Some(SeasonPhase::Active);
    *state.manual_tick_offset.write() = 280;
    assert!(!state.is_endgame_ap_boost_active_at(entry));
    *state.phase_override.write() = None;
    // 手動で5回進めた場合は355 Tickのうち284 Tickで発動する。
    *state.manual_tick_offset.write() = 5;
    assert!(!state.is_endgame_ap_boost_active_at(before - chrono::Duration::hours(1)));
    assert!(state.is_endgame_ap_boost_active_at(before));
    *state.manual_tick_offset.write() = 0;

    state.execute_scheduled_tick(false, before.timestamp() / 60, None, before)
        .await.unwrap().unwrap();
    let balance = "SELECT ap FROM users WHERE id = 1";
    assert_eq!(sqlx::query_scalar::<_, i64>(balance).fetch_one(&state.pool).await.unwrap(), 10);
    state.pool.close().await;

    let resumed = bootstrap_server_with_clock(cfg, || entry).await.unwrap();
    assert!(resumed.is_resumed_existing_season);
    let state = resumed.state;
    assert_eq!(*state.map_regenerated_at.read(), Some(reset));
    assert!(state.endgame_boost_active.load(Ordering::Acquire));
    assert_eq!(state.effective_ap_bounds_at(entry), (100, 20, 20));
    let mut rx = state.broadcast_tx.subscribe();
    let tick = state.execute_scheduled_tick(false, entry.timestamp() / 60, None, entry)
        .await.unwrap().unwrap();
    assert_eq!(tick.tick_number, 280);
    let mut event = None;
    while let Ok(frame) = rx.try_recv() {
        if frame.first() == Some(&crate::protocol::OP_SERVER_EVENT_JSON) {
            let ev: serde_json::Value = serde_json::from_slice(&frame[1..]).unwrap();
            if ev["type"] == "hourly_tick" {
                event = Some(ev);
            }
        }
    }
    assert_eq!(event.unwrap()["endgame_boost"], true);
    assert_eq!(sqlx::query_scalar::<_, i64>(balance).fetch_one(&state.pool).await.unwrap(), 30);
    state.execute_scheduled_tick(true, end.timestamp() / 60, None, end)
        .await.unwrap().unwrap();
    assert!(!state.is_endgame_ap_boost_active_at(end));
    assert_eq!(sqlx::query_scalar::<_, i64>(balance).fetch_one(&state.pool).await.unwrap(), 30);
    state.pool.close().await;
    let _ = std::fs::remove_dir_all(dir);
}
#[tokio::test]
async fn bootstrap_server_persists_adjusted_ticks_on_first_boot() {
    let (temp_dir, cfg) = temp_bootstrap_config("initial_ticks");
    let pool = db::init_db(&cfg.db_path).await.unwrap();
    let mut rules = db::load_game_rules(&pool).await.unwrap();
    // 実行月と日数の異なる起点月を選び、初回起動で必ず補正を発生させる。
    rules.season_origin_month = 202001;
    let schedule = SeasonSchedule::from_rules(rules);
    let expected = schedule.max_ticks(season::compute_cycle_id(Utc::now(), schedule));
    if expected == schedule.max_ticks(1) {
        rules.season_origin_month = 202002;
    }
    rules.max_ticks = SeasonSchedule::from_rules(rules).max_ticks(1);
    assert_ne!(rules.max_ticks, expected);
    db::save_setting(&pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    pool.close().await;

    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    assert_eq!(ctx.state.current_game_rules().max_ticks, expected);
    assert_eq!(db::load_game_rules(&ctx.state.pool).await.unwrap().max_ticks, expected);
    ctx.state.pool.close().await;
    drop(ctx);

    let resumed = bootstrap_server(cfg).await.unwrap();
    assert!(resumed.is_resumed_existing_season);
    assert_eq!(resumed.state.current_game_rules().max_ticks, expected);
    resumed.state.pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_resumes_existing_season_preserving_entities_and_board() {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};

    let (temp_dir, cfg) = temp_bootstrap_config("resume");
    let ctx = bootstrap_server(cfg.clone()).await.expect("初回起動が成功すること");
    let sid = ctx.state.current_season_id();
    let now = db::now_rfc3339();

    let (lx, ly) = {
        let mut board = ctx.state.board.write();
        let (lx, ly) = find_first_land_cell(&board);
        let idx = board.idx(lx, ly);
        board.cells[idx].faction_id = 1;
        board.cells[idx].color_id = 5;
        board.cells[idx].layers = 1;
        board.cells[idx].set_core(true);
        board.mark_chunk_dirty(lx, ly);
        (lx, ly)
    };
    let mut tx = db::begin_immediate(&ctx.state.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at)
         VALUES (1, 'alice', 'hash', 1, 10, ?1), (2, 'bob', 'hash', 2, 20, ?1)",
    )
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at)
         VALUES (1, ?1, 'Alpha', 5, 1, 1, 1, 1, ?2), (2, ?1, 'Beta', 6, 2, 0, 0, 0, ?2)",
    )
    .bind(sid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?1), (2, 2, ?1)",
    )
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at)
         VALUES (?, 1, 2, 5, ?)",
    )
    .bind(sid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // 未保存の領土とアクセス統計を含めてバックアップし、原本と別のパスで復旧する。
    ctx.state.record_account_presence(ctx.state.map_generation.load(Ordering::Acquire), true);
    let backup = {
        let _guard = ctx.state.db_backup_lock.lock().await;
        ctx.state.create_db_backup().await.unwrap()
    };
    let mut restored = cfg.clone();
    restored.db_path = temp_dir.join("restored.db");
    std::fs::copy(cfg.backup_dir.join(&backup.backup.filename), &restored.db_path).unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    // 起動時の自動修復が走る前に、復旧用コピーを読み取り専用で検証する。
    let opts = SqliteConnectOptions::new().filename(&restored.db_path).read_only(true);
    let mut copy = SqliteConnection::connect_with(&opts).await.unwrap();
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut copy)
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    assert!(sqlx::query("PRAGMA foreign_key_check")
        .fetch_optional(&mut copy)
        .await
        .unwrap()
        .is_none());
    let max_peak: Option<i64> = sqlx::query_scalar("SELECT MAX(peak) FROM account_access_stats")
        .fetch_one(&mut copy)
        .await
        .unwrap();
    assert_eq!(max_peak, Some(1));
    copy.close().await.unwrap();

    assert_resumed_season(cfg, sid, lx, ly).await;
    assert_resumed_season(restored, sid, lx, ly).await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
async fn assert_resumed_season(cfg: Config, sid: i64, lx: usize, ly: usize) {
    let ctx2 = bootstrap_server(cfg).await.expect("再起動復元が成功すること");
    assert!(ctx2.is_resumed_existing_season);
    assert_eq!(ctx2.state.current_season_id(), sid);
    assert_eq!(
        db::load_setting_strict(&ctx2.state.pool, "server_boot_epoch")
            .await
            .unwrap()
            .as_deref(),
        Some("2")
    );
    let leaders: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT f.id, f.name, u.username FROM factions f
         JOIN users u ON u.id = f.leader_user_id AND u.faction_id = f.id
         JOIN faction_members m ON m.faction_id = f.id AND m.user_id = u.id
         WHERE f.season_id = ? AND f.is_extinct = 0 ORDER BY f.id",
    )
    .bind(sid)
    .fetch_all(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(
        leaders,
        vec![
            (1, "Alpha".into(), "alice".into()),
            (2, "Beta".into(), "bob".into()),
        ]
    );
    let truce_ticks: i64 = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = ? AND faction_a = 1 AND faction_b = 2",
    )
    .bind(sid)
    .fetch_one(&ctx2.state.pool)
    .await
    .unwrap();
    assert_eq!(truce_ticks, 5);
    {
        let board = ctx2.state.board.read();
        let idx = board.idx(lx, ly);
        let cell = &board.cells[idx];
        assert_eq!((cell.faction_id, cell.color_id, cell.layers), (1, 5, 1));
        assert!(cell.is_core());
    }

    ctx2.state.pool.close().await;
    drop(ctx2);
}
#[tokio::test]
async fn bootstrap_server_releases_manual_preparation_only_for_the_scheduled_cycle() {
    for (label, restart_cycle) in [("missed_cycle", 4), ("scheduled_open", 2)] {
        let (dir, cfg) = temp_bootstrap_config(label);
        let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
        let setup = season::cycle_start_utc(1, schedule) + chrono::Duration::hours(1);
        let due = season::cycle_start_utc(2, schedule);
        let restart = season::cycle_start_utc(restart_cycle, schedule) + chrono::Duration::minutes(1);
        let ctx = bootstrap_server_with_clock(cfg.clone(), || setup).await.unwrap();
        let sid = ctx.state.current_season_id();
        crate::api::apply_phase_override_change_at(
            &ctx.state, Some(SeasonPhase::Preparation), setup,
        ).await.unwrap();
        assert_eq!(ctx.state.current_prep_auto_start_at(), Some(due.timestamp()));
        sqlx::query("INSERT INTO users (username, password_hash, ap, created_at) VALUES ('prev', '', 10, ?)")
            .bind(db::now_rfc3339()).execute(&ctx.state.pool).await.unwrap();
        ctx.state.pool.close().await;
        drop(ctx);

        // 開幕予定の回までは現盤面を保持し、その後のシーズンは通常どおり別盤面にする。
        let resumed = bootstrap_server_with_clock(cfg.clone(), || restart).await.unwrap();
        let state = &resumed.state;
        let same_board = restart_cycle == 2;
        assert_eq!(resumed.is_resumed_existing_season, same_board);
        assert_eq!(state.current_phase_override(), None);
        assert_eq!(state.current_prep_auto_start_at(), None);
        assert_eq!(state.phase_at(restart), SeasonPhase::Active);
        assert_eq!(state.current_cycle_id(), restart_cycle);
        assert_eq!(state.current_season_id(), sid + restart_cycle - 2);
        assert_eq!(state.current_game_rules().max_ticks, schedule.max_ticks(restart_cycle));
        assert_eq!(db::load_setting(&state.pool, "last_active_cycle_id").await,
            Some(restart_cycle.to_string()));
        assert_eq!(db::load_setting(&state.pool, "prep_auto_start_at").await, None);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM users")
            .fetch_one(&state.pool).await.unwrap(), i64::from(same_board));
        let archive: Option<(i64, i64)> = sqlx::query_as(
            "SELECT season_number, start_unix FROM timelapse_archives WHERE season_id = ?",
        ).bind(sid).fetch_optional(&state.pool).await.unwrap();
        assert_eq!(archive, (!same_board).then_some((2, due.timestamp())));
        state.pool.close().await;
        drop(resumed);

        let reopened = bootstrap_server_with_clock(cfg, || restart).await.unwrap();
        assert!(reopened.is_resumed_existing_season);
        assert_eq!(reopened.state.current_season_id(), sid + restart_cycle - 2);
        assert_eq!(reopened.state.current_cycle_id(), restart_cycle);
        reopened.state.pool.close().await;
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn bootstrap_server_cross_season_rollover_resets_entities_and_advances_season() {
    check_offline_rollover(false).await;
}

#[tokio::test]
async fn bootstrap_server_cross_season_rollover_defaults_only_for_missing_meta() {
    check_offline_rollover(true).await;
}

async fn check_offline_rollover(missing_meta: bool) {
    let (temp_dir, cfg) = temp_bootstrap_config(if missing_meta { "rollover_missing" } else { "rollover_invalid" });
    let ctx = bootstrap_server(cfg.clone()).await.expect("初回起動が成功すること");
    let prev_sid = ctx.state.current_season_id();
    let mut rules = ctx.state.current_game_rules();
    rules.season_origin_month = 202001;
    let schedule = SeasonSchedule::from_rules(rules);
    let (prev_cycle, target_cycle) = season::tests::rollover_cycles(schedule);
    let sid = prev_sid + (target_cycle - prev_cycle);
    rules.max_ticks = schedule.max_ticks(prev_cycle);
    db::save_setting(&ctx.state.pool, "game_rules", &serde_json::to_string(&rules).unwrap()).await.unwrap();
    let now = db::now_rfc3339();

    let mut tx = db::begin_immediate(&ctx.state.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, faction_id, ap, created_at) VALUES (1, 'bob', 'hash', 1, 10, ?)",
    )
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, ?, 'OldFaction', 3, 1, 0, 0, 1, ?)",
    )
    .bind(prev_sid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .unwrap();
    db::save_setting_in_tx(&mut tx, "last_active_season_id", &prev_sid.to_string())
        .await
        .unwrap();
    db::save_setting_in_tx(&mut tx, "last_active_cycle_id", &prev_cycle.to_string())
        .await
        .unwrap();
    let rollover = season::cycle_start_utc(target_cycle, schedule) + chrono::Duration::days(3);
    if missing_meta {
        sqlx::query("DELETE FROM chunks WHERE season_id = ?")
            .bind(prev_sid).execute(&mut *tx).await.unwrap();
        sqlx::query("DELETE FROM season_map_meta WHERE season_id = ?")
            .bind(prev_sid).execute(&mut *tx).await.unwrap();
    } else {
        sqlx::query("UPDATE season_map_meta SET max_lake_count = 3, max_lake_area_pct = 0 WHERE season_id = ?")
            .bind(prev_sid).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    if !missing_meta {
        let err = bootstrap_server_with_clock(cfg.clone(), || rollover)
            .await.err().expect("前期設定の破損時は切替前に停止すること");
        assert!(err.contains("前シーズン") && err.contains("湖"), "{err}");
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&cfg.db_path);
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        assert!(db::load_existing_board_only(&pool, sid).await.unwrap().is_none());
        assert_eq!(db::load_setting_strict(&pool, "last_active_season_id").await.unwrap(), Some(prev_sid.to_string()));
        assert_eq!(db::load_setting_strict(&pool, "last_active_cycle_id").await.unwrap(), Some(prev_cycle.to_string()));
        assert_eq!(db::load_game_rules(&pool).await.unwrap(), rules);
        let membership: (i64, i64) = sqlx::query_as(
            "SELECT u.faction_id, f.season_id FROM users u JOIN factions f ON f.id = u.faction_id WHERE u.id = 1",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(membership, (1, prev_sid));
        assert_eq!(sqlx::query("UPDATE season_map_meta SET max_lake_area_pct = 7 WHERE season_id = ? AND max_lake_area_pct = 0")
            .bind(prev_sid).execute(&pool).await.unwrap().rows_affected(), 1);
        pool.close().await;
    }

    let ctx2 = bootstrap_server_with_clock(cfg, || rollover).await.expect("シーズン跨ぎ起動が成功すること");
    let params = db::load_map_meta(&ctx2.state.pool, sid).await.unwrap().unwrap();
    let mut expected_params = MapGenParams::default_with_seed(params.seed);
    if !missing_meta {
        expected_params.max_lake_count = Some(3);
        expected_params.max_lake_area_pct = 7;
    }
    assert_eq!(params, expected_params);
    assert_eq!(ctx2.state.tick_number_at(rollover), 0);
    assert!(!ctx2.is_resumed_existing_season);
    let expected = schedule.max_ticks(target_cycle);
    assert_eq!(ctx2.state.current_game_rules().max_ticks, expected);
    assert_eq!(db::load_game_rules(&ctx2.state.pool).await.unwrap().max_ticks, expected);
    let archive: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT season_id, season_number, start_unix, end_unix FROM timelapse_archives WHERE retained = 1"
    ).fetch_one(&ctx2.state.pool).await.unwrap();
    assert_eq!(archive, (
        prev_sid,
        prev_cycle,
        season::cycle_start_utc(prev_cycle, schedule).timestamp(),
        season::cycle_end_utc(prev_cycle, schedule).timestamp(),
    ));
    assert_eq!(ctx2.state.current_season_id(), sid);
    let user_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&ctx2.state.pool)
        .await
        .unwrap();
    let faction_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM factions")
        .fetch_one(&ctx2.state.pool)
        .await
        .unwrap();
    assert_eq!(user_cnt, 0);
    assert_eq!(faction_cnt, 0);
    assert_eq!(
        db::load_setting_strict(&ctx2.state.pool, "last_active_season_id")
            .await
            .unwrap()
            .as_deref(),
        Some(sid.to_string().as_str())
    );

    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_rejects_missing_board_on_existing_season_without_mutating_db() {
    let (temp_dir, cfg) = temp_bootstrap_config("missing_board");
    let ctx = bootstrap_server(cfg.clone())
        .await
        .expect("初回起動が成功すること");
    let sid = ctx.state.current_season_id();
    assert_eq!(
        db::load_setting_strict(&ctx.state.pool, "server_boot_epoch")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );

    // 既存シーズンの盤面データ（chunks / season_map_meta）が欠落した状態を再現する
    sqlx::query("DELETE FROM chunks WHERE season_id = ?")
        .bind(sid)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM season_map_meta WHERE season_id = ?")
        .bind(sid)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("既存シーズンの盤面データ欠落時は復元エラーで停止するべきです"),
        Err(e) => e,
    };
    assert!(
        err.contains("盤面データ") && err.contains("復元"),
        "明確な復元エラーを返すべきです: {}",
        err
    );

    // 書き換え前に停止しており、chunks/season_map_meta が生成されず server_boot_epoch も進んでいないこと
    use sqlx::Connection;
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&cfg.db_path)
        .read_only(true);
    let mut ro = sqlx::SqliteConnection::connect_with(&opts).await.unwrap();
    let chunk_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chunks WHERE season_id = ?")
        .bind(sid)
        .fetch_one(&mut ro)
        .await
        .unwrap();
    let meta_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM season_map_meta WHERE season_id = ?")
            .bind(sid)
            .fetch_one(&mut ro)
            .await
            .unwrap();
    let boot_epoch: Option<String> =
        sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'server_boot_epoch'")
            .fetch_optional(&mut ro)
            .await
            .unwrap();
    assert_eq!(chunk_count, 0);
    assert_eq!(meta_count, 0);
    assert_eq!(boot_epoch.as_deref(), Some("1"));
    ro.close().await.unwrap();

    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_rejects_existing_db_missing_season_id_without_mutating_data() {
    let (temp_dir, cfg) = temp_bootstrap_config("missing_season_id_existing_db");
    let ctx = bootstrap_server(cfg.clone())
        .await
        .expect("完全な新規DBの初回起動が成功すること");
    assert!(!ctx.is_resumed_existing_season);

    // シーズン2の稼働中データを模擬（シーズン1で初期化されると reconcile で所属・AP・自動塗り設定・申請が壊れる構成）
    let season_id = 2i64;
    let now = db::now_rfc3339();
    db::save_setting(&ctx.state.pool, "last_active_season_id", &season_id.to_string())
        .await
        .unwrap();
    sqlx::query("UPDATE season_map_meta SET season_id = ?")
        .bind(season_id)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chunks SET season_id = ?")
        .bind(season_id)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at) VALUES (10, ?, 'Alpha', 1, 1, ?)",
    )
    .bind(season_id)
    .bind(&now)
    .execute(&ctx.state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, auto_paint_mode, auto_paint_targets, created_at)
         VALUES (1, 'alice', 'hash', 77, 10, 1, 'target', '{\"10\":true}', ?),
                (2, 'bob', 'hash', 45, 0, 0, 'all', '{}', ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&ctx.state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at) VALUES (10, 1, 0, ?)")
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_join_requests (faction_id, user_id, created_at) VALUES (10, 2, ?)")
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();

    // ケース1: last_active_season_id だけが欠損した既存DB
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_active_season_id'")
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    let boot_epoch_before = db::load_setting_strict(&ctx.state.pool, "server_boot_epoch")
        .await
        .unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("last_active_season_id 欠損の既存DBは起動拒否されるべきです"),
        Err(e) => e,
    };
    assert!(
        err.contains("last_active_season_id"),
        "エラーメッセージに欠損キーが含まれること: {}",
        err
    );

    // ケース2: last_active_season_id と last_active_cycle_id の両方が欠損していても恒久データがあれば拒否
    let inspect_pool = db::init_db(&cfg.db_path).await.unwrap();
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_active_cycle_id'")
        .execute(&inspect_pool)
        .await
        .unwrap();
    inspect_pool.close().await;

    let err2 = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("両ID欠損でも恒久データがある既存DBは起動拒否されるべきです"),
        Err(e) => e,
    };
    assert!(
        err2.contains("last_active_season_id"),
        "エラーメッセージに欠損キーが含まれること: {}",
        err2
    );

    // 書き込みが一切行われず、既存ユーザーの所属・AP・自動塗り設定・参加申請・boot_epoch が無傷であること
    let verify_pool = db::init_db(&cfg.db_path).await.unwrap();
    assert_eq!(
        db::load_setting_strict(&verify_pool, "last_active_season_id")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        db::load_setting_strict(&verify_pool, "server_boot_epoch")
            .await
            .unwrap(),
        boot_epoch_before
    );
    let (ap, fid, ap_enabled, targets): (i64, i64, i64, String) = sqlx::query_as(
        "SELECT ap, faction_id, auto_paint_enabled, auto_paint_targets FROM users WHERE id = 1",
    )
    .fetch_one(&verify_pool)
    .await
    .unwrap();
    assert_eq!((ap, fid, ap_enabled, targets.as_str()), (77, 10, 1, "{\"10\":true}"));
    let member_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_members WHERE faction_id = 10 AND user_id = 1")
        .fetch_one(&verify_pool)
        .await
        .unwrap();
    assert_eq!(member_cnt, 1);
    let req_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM faction_join_requests WHERE faction_id = 10 AND user_id = 2")
        .fetch_one(&verify_pool)
        .await
        .unwrap();
    assert_eq!(req_cnt, 1);
    let meta_seasons: Vec<i64> = sqlx::query_scalar("SELECT season_id FROM season_map_meta ORDER BY season_id")
        .fetch_all(&verify_pool)
        .await
        .unwrap();
    assert_eq!(meta_seasons, vec![2]);

    verify_pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_rejects_second_instance_on_different_port_and_allows_restart_after_shutdown() {
    let (temp_dir, cfg1) = temp_bootstrap_config("dual_process_lock");
    let listener1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let addr2 = listener2.local_addr().unwrap();
    assert_ne!(addr1.port(), addr2.port());

    let mut cfg1 = cfg1;
    cfg1.bind_addr = addr1.to_string();
    let ctx1 = bootstrap_server(cfg1.clone())
        .await
        .expect("1つ目の起動が成功すること");
    let epoch_after_first = db::load_setting_strict(&ctx1.state.pool, "server_boot_epoch")
        .await
        .unwrap();
    assert_eq!(epoch_after_first.as_deref(), Some("1"));

    // 別ポートで同じDBを開こうとした場合は初期化前に排他ロックで拒否されること
    let mut cfg2 = cfg1.clone();
    cfg2.bind_addr = addr2.to_string();
    let err = match bootstrap_server(cfg2.clone()).await {
        Ok(_) => panic!("同一DBの別ポート二重起動は拒否されるべきです"),
        Err(e) => e,
    };
    assert!(
        err.contains("既に別プロセスで起動中") || err.contains("ロック"),
        "排他ロック拒否のエラーメッセージであること: {}",
        err
    );

    // 同じDBを指す別表記パス（`.` 経由）でも同一ロックで拒否されること
    let mut cfg2_alias = cfg2.clone();
    cfg2_alias.db_path = temp_dir.join(".").join("seiryokuzu.db");
    assert!(
        bootstrap_server(cfg2_alias).await.is_err(),
        "別表記パスでも同一DBの二重起動は拒否されるべきです"
    );

    // 二重起動拒否によってDBが書き換わっていないこと
    assert_eq!(
        db::load_setting_strict(&ctx1.state.pool, "server_boot_epoch")
            .await
            .unwrap()
            .as_deref(),
        Some("1")
    );

    // 正常終了（DBクローズとロック解放）後は別ポートでも再起動できること
    drop(listener1);
    ctx1.state.pool.close().await;
    drop(ctx1);

    let ctx2 = bootstrap_server(cfg2)
        .await
        .expect("正常終了後の再起動が成功すること");
    assert!(ctx2.is_resumed_existing_season);
    assert_eq!(
        db::load_setting_strict(&ctx2.state.pool, "server_boot_epoch")
            .await
            .unwrap()
            .as_deref(),
        Some("2")
    );
    drop(listener2);
    ctx2.state.pool.close().await;
    drop(ctx2);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_rejects_active_db_inside_backup_dir_without_mutating_db() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("active_db_in_backup_dir");
    std::fs::create_dir_all(&cfg.backup_dir).unwrap();
    cfg.db_path = cfg.backup_dir.join("seiryokuzu_backup_20260101_000000_000.db");
    std::fs::write(&cfg.db_path, b"restored-db-placeholder").unwrap();

    assert!(cfg.validate_static_dir_safety().is_err());
    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("バックアップ保管先内の稼働DBは起動拒否されるべきです"),
        Err(e) => e,
    };
    assert!(
        err.contains("バックアップディレクトリ"),
        "設定検証エラーであること: {}",
        err
    );
    assert_eq!(
        std::fs::read(&cfg.db_path).unwrap(),
        b"restored-db-placeholder",
        "拒否時に稼働DBファイルが変更・削除されないこと"
    );

    // 保管先の外であっても管理対象バックアップ命名のままライブDBとして開くことは拒否されること
    let mut managed_outside = cfg.clone();
    managed_outside.db_path = temp_dir.join("seiryokuzu_backup_20260101_000000_000.db");
    assert!(managed_outside.validate_backup_dir_safety().is_err());
    assert!(bootstrap_server(managed_outside).await.is_err());

    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn runtime_startup_rejects_memory_db_while_test_init_memory_db_works() {
    let mut cfg = test_config_with_origins(vec![]);
    for rejected in [
        ":memory:",
        "file:memdb1?mode=memory&cache=shared",
        "file:seiryokuzu.db",
        "file:///tmp/seiryokuzu.db",
        "sqlite:seiryokuzu.db",
        "sqlite://seiryokuzu.db",
        "",
    ] {
        cfg.db_path = PathBuf::from(rejected);
        assert!(
            cfg.validate_db_path_for_runtime().is_err(),
            "非通常DBパス {rejected:?} は起動検証で拒否されるべきです"
        );
        assert!(
            bootstrap_server(cfg.clone()).await.is_err(),
            "非通常DBパス {rejected:?} は bootstrap_server で拒否されるべきです"
        );
        assert!(
            db::init_db_with_synchronous(std::path::Path::new(rejected), false)
                .await
                .is_err(),
            "非通常DBパス {rejected:?} は init_db_with_synchronous で拒否されるべきです"
        );
    }

    // `mode=memory` を含むだけの通常ファイル名は部分一致で誤拒否しないこと
    let (temp_dir, mut normal_cfg) = temp_bootstrap_config("normal_name_with_mode_eq_memory");
    normal_cfg.db_path = temp_dir.join("my_mode=memory_game.db");
    assert!(normal_cfg.validate_db_path_for_runtime().is_ok());
    let ctx = bootstrap_server(normal_cfg)
        .await
        .expect("通常ファイル名に mode=memory を含んでも起動できること");
    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);

    // テスト専用の init_memory_db は引き続き利用可能であること
    let pool = db::init_memory_db().await.unwrap();
    let one: i64 = sqlx::query_scalar("SELECT 1").fetch_one(&pool).await.unwrap();
    assert_eq!(one, 1);
    pool.close().await;
}
#[tokio::test]
async fn bootstrap_server_allows_retry_after_first_boot_failure_before_season_commit() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("first_boot_retry");
    // VAPID 秘密鍵を不正値にして、admin_auth_fingerprint / server_boot_epoch 保存後・初回シーズン確定前に失敗させる
    cfg.vapid_private_key = Some("not-a-valid-vapid-key".into());
    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("不正なVAPID鍵での初回起動は失敗するべきです"),
        Err(e) => e,
    };
    assert!(
        err.contains("VAPID"),
        "VAPID 初期化エラーで途中失敗していること: {}",
        err
    );

    // 設定を修正して再試行すると、初回シーズン未確定のため正常に初回起動できること
    cfg.vapid_private_key = None;
    let ctx = bootstrap_server(cfg)
        .await
        .expect("設定修正後の初回起動リトライが成功するべきです");
    assert!(!ctx.is_resumed_existing_season);
    assert_eq!(ctx.state.current_season_id(), 1);
    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn pending_capture_alone_blocks_startup_before_wal_and_migration() {
    assert_timelapse_data_blocks_fresh_start(
        "pending_capture_without_season_id",
        "INSERT INTO timelapse_pending_captures
         (season_id, map_generation, capture_seq, tick_number, board_width, board_height,
          snapshot_gz, faction_names_json, created_at)
         VALUES (1, 0, 1, 1, 10, 10, X'1f8b', '[]', '2026-12-16T00:00:00Z')",
    ).await;
}

#[tokio::test]
async fn timelapse_color_history_alone_blocks_startup_before_wal_and_migration() {
    assert_timelapse_data_blocks_fresh_start(
        "timelapse_colors_without_season_id",
        "INSERT INTO timelapse_faction_colors (season_id, frame_id, faction_id, color_id)
         VALUES (1, 2, 3, 4)",
    ).await;
}

async fn assert_timelapse_data_blocks_fresh_start(name: &str, insert: &'static str) {
    let (dir, cfg) = temp_bootstrap_config(name);
    let pool = db::init_delete_journal_db(&cfg.db_path).await.unwrap();
    assert!(!has_persistent_db_data(&pool).await.unwrap());
    sqlx::query(insert).execute(&pool).await.unwrap();
    // 読み取り専用の事前検査に加え、プール初期化後の検査でも検出する。
    let detected_after_init = has_persistent_db_data(&pool).await.unwrap();
    sqlx::query("PRAGMA user_version = 10").execute(&pool).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "delete");
    pool.close().await;
    let before = std::fs::read(&cfg.db_path).unwrap();

    let err = bootstrap_server(cfg.clone()).await.err()
        .expect("タイムラプス関連データだけが残るDBを初回起動として扱ってはいけない");
    assert!(err.contains("last_active_season_id") && err.contains("WAL切替"), "{err}");
    assert!(std::fs::read(&cfg.db_path).unwrap() == before, "起動拒否前にDBが変更された");
    let mut wal = cfg.db_path.as_os_str().to_os_string();
    wal.push("-wal");
    assert!(!PathBuf::from(wal).exists());
    assert!(detected_after_init);
    let _ = std::fs::remove_dir_all(dir);
}
#[tokio::test]
async fn missing_season_id_with_real_data_stops_before_wal_switch_and_migration_while_metadata_only_retry_works() {
    use chrono::TimeZone;
    use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

    let fixed_now = Utc.with_ymd_and_hms(2026, 4, 15, 12, 0, 0).unwrap();

    // 1) 実データを持つ既存 DB（DELETE ジャーナルモード・旧 user_version=6）で last_active_season_id 欠損時、
    //    WAL 切替やマイグレーションの前に読み取り専用事前検査で停止し、DB ファイルを変更しないこと
    {
        let (temp_dir, cfg) = temp_bootstrap_config("readonly_preflight_missing_sid");
        let pool = db::init_delete_journal_db(&cfg.db_path).await.unwrap();
        sqlx::query("INSERT INTO users (username, password_hash, ap, created_at) VALUES ('prev', '', 10, ?)")
            .bind(db::now_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("PRAGMA user_version = 6").execute(&pool).await.unwrap();
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "delete");
        assert_eq!(db::load_setting(&pool, "last_active_season_id").await, None);
        assert!(has_persistent_db_data(&pool).await.unwrap());
        pool.close().await;
        let before_bytes = std::fs::read(&cfg.db_path).unwrap();

        let err = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .err()
            .expect("実データあり・last_active_season_id 欠損DBは起動拒否されるべきです");
        assert!(
            err.contains("last_active_season_id") && err.contains("WAL切替"),
            "想定外エラー: {err}"
        );

        // WAL 切替もマイグレーションも行われず、ファイル内容も一切変更されていないこと
        let after_bytes = std::fs::read(&cfg.db_path).unwrap();
        assert_eq!(
            before_bytes, after_bytes,
            "読み取り専用事前検査で停止し DB ファイルを1バイトも書き換えてはいけません"
        );
        let mut wal_path = cfg.db_path.as_os_str().to_os_string();
        wal_path.push("-wal");
        assert!(!PathBuf::from(wal_path).exists(), "-wal が作成されてはいけません");

        let ro_opts = SqliteConnectOptions::new().filename(&cfg.db_path).read_only(true);
        let mut ro_conn = SqliteConnection::connect_with(&ro_opts).await.unwrap();
        let jm: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&mut ro_conn)
            .await
            .unwrap();
        let uv: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut ro_conn)
            .await
            .unwrap();
        ro_conn.close().await.unwrap();
        assert_eq!(jm.to_ascii_lowercase(), "delete", "WAL 切替されてはいけません");
        assert_eq!(uv, 6, "マイグレーションが実行されてはいけません");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 2) 初回起動途中で起動メタデータのみ残った DB は再試行で正常起動でき、完全新規 DB も正常起動できること
    for legacy in [false, true] {
        let (temp_dir, cfg) = temp_bootstrap_config("readonly_preflight_metadata_retry");
        let pool = db::init_db(&cfg.db_path).await.unwrap();
        if legacy {
            // v7 では未確定撮影テーブルがまだ存在しない。
            for sql in ["DROP TABLE timelapse_pending_captures", "PRAGMA user_version = 7"] {
                sqlx::query(sql).execute(&pool).await.unwrap();
            }
        }
        db::save_setting(&pool, "server_boot_epoch", "1").await.unwrap();
        pool.close().await;

        let ctx = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .expect("起動メタデータのみ残った初回失敗DBは再試行で正常起動できるべきです");
        assert!(!ctx.is_resumed_existing_season);
        ctx.state.pool.close().await;
        drop(ctx);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
    {
        let (temp_dir, cfg) = temp_bootstrap_config("readonly_preflight_fresh_db");
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .expect("完全新規DBは正常起動できるべきです");
        assert!(!ctx.is_resumed_existing_season);
        ctx.state.pool.close().await;
        drop(ctx);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn bootstrap_rejects_unsafe_resolved_db_paths_without_opening_db() {
    use chrono::TimeZone;

    let fixed_now = Utc.with_ymd_and_hms(2026, 4, 15, 12, 0, 0).unwrap();

    // 1) 本番モードで static_dir 配下の DB パスを指定した場合は DB を作成・オープンせずに拒否する
    {
        let (temp_dir, mut cfg) = temp_bootstrap_config("reject_db_under_static_dir");
        let static_dir = temp_dir.join("public");
        std::fs::create_dir_all(&static_dir).unwrap();
        cfg.dev_mode = false;
        cfg.static_dir = static_dir.clone();
        cfg.db_path = static_dir.join("exposed.db");

        let err = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .err()
            .expect("static_dir 配下の DB パスは起動拒否されるべきです");
        assert!(err.contains("SEIRYOKUZU_STATIC_DIR"), "想定外エラー: {err}");
        assert!(
            !cfg.db_path.exists(),
            "拒否時に DB ファイルが新規作成・オープンされてはいけません"
        );
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 2) 未作成親ディレクトリと `..` を経由して既存のディレクトリまたは管理対象バックアップへ到達するパスは
    //    親作成後の再検査で拒否し、対象を開かず変更しないこと
    {
        let (temp_dir, mut cfg) = temp_bootstrap_config("reject_after_parent_create_recheck");
        let existing_dir = temp_dir.join("not_a_file.db");
        std::fs::create_dir_all(&existing_dir).unwrap();
        cfg.db_path = temp_dir
            .join("missing_parent")
            .join("..")
            .join("not_a_file.db");

        let err = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .err()
            .expect("親作成後にディレクトリへ解決される DB パスは拒否されるべきです");
        assert!(err.contains("通常ファイルではありません"), "想定外エラー: {err}");

        let managed_backup =
            temp_dir.join("seiryokuzu_backup_0123456789abcdef_20260401_120000_000.db");
        let original_bytes = b"not-a-sqlite-db-must-stay-untouched";
        std::fs::write(&managed_backup, original_bytes).unwrap();
        cfg.db_path = temp_dir
            .join("missing_parent_2")
            .join("..")
            .join("seiryokuzu_backup_0123456789abcdef_20260401_120000_000.db");

        let err = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .err()
            .expect("親作成後に管理対象バックアップへ解決される DB パスは拒否されるべきです");
        assert!(err.contains("管理対象のバックアップファイル"), "想定外エラー: {err}");
        assert_eq!(
            std::fs::read(&managed_backup).unwrap(),
            original_bytes,
            "拒否された管理対象バックアップファイルが書き換えられてはいけません"
        );
        assert!(
            !temp_dir
                .join("seiryokuzu_backup_0123456789abcdef_20260401_120000_000.db-wal")
                .exists(),
            "拒否時に SQLite が開かれて WAL が生成されてはいけません"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 3) 末尾区切り文字や終端 `.` / `..` を含む DB パスは正規化前に拒否し、意図しない新規 DB ファイルを作成しないこと
    {
        let (temp_dir, mut cfg) = temp_bootstrap_config("reject_trailing_sep_and_dot");
        let base_str = temp_dir.to_string_lossy().to_string();
        let mut bad_paths = vec![
            std::path::PathBuf::from(format!("{base_str}/intended_dir/")),
            std::path::PathBuf::from(format!("{base_str}/intended_dir/.")),
            std::path::PathBuf::from(format!("{base_str}/intended_dir/..")),
            std::path::PathBuf::from("."),
            std::path::PathBuf::from(".."),
        ];
        #[cfg(windows)]
        {
            bad_paths.push(std::path::PathBuf::from(format!(r"{base_str}\intended_dir\")));
            bad_paths.push(std::path::PathBuf::from(format!(r"{base_str}\intended_dir\.")));
        }
        for bad in bad_paths {
            cfg.db_path = bad.clone();
            assert!(
                cfg.validate_db_path_for_runtime().is_err(),
                "末尾不正パス ({}) は起動前検証で拒否されるべきです",
                bad.display()
            );
            assert!(
                db::resolve_runtime_db_path(&bad, true).is_err(),
                "末尾不正パス ({}) は実体パス解決で拒否されるべきです",
                bad.display()
            );
            assert!(
                bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
                    .await
                    .is_err(),
                "末尾不正パス ({}) は bootstrap で拒否されるべきです",
                bad.display()
            );
        }
        assert!(
            !temp_dir.join("intended_dir").exists(),
            "末尾区切りや終端ドットが落とされて意図しない新規DBファイルが作成されてはいけません"
        );
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 4) 親未作成時の仮のパス表記・仮候補と確定実体が異なる正常系（公開ツリーとは無関係な配置）:
    //    alias_root/link_to_outside/missing_sub/safe.db は表記上 alias_root 配下だが、
    //    リンク先の実体は outside_nested/missing_sub/safe.db であり、
    //    事前チェックでも bootstrap でも誤拒否せず確定実体で正常起動できること
    {
        let (temp_dir, mut cfg) = temp_bootstrap_config("preflight_differs_from_resolved_ok");
        let static_dir = temp_dir.join("public");
        let alias_root = temp_dir.join("alias_root");
        let outside_root = temp_dir.join("outside_root");
        let outside_nested = outside_root.join("nested");
        std::fs::create_dir_all(&static_dir).unwrap();
        std::fs::create_dir_all(&alias_root).unwrap();
        std::fs::create_dir_all(&outside_nested).unwrap();

        let link_dir = alias_root.join("link_to_outside");
        let linked = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside_nested, &link_dir).is_ok()
            }
            #[cfg(windows)]
            {
                std::process::Command::new("cmd")
                    .args([
                        "/C",
                        "mklink",
                        "/J",
                        &link_dir.to_string_lossy(),
                        &outside_nested.to_string_lossy(),
                    ])
                    .output()
                    .is_ok_and(|o| o.status.success())
            }
        };
        if linked {
            cfg.dev_mode = false;
            cfg.static_dir = static_dir.clone();
            cfg.db_path = link_dir.join("missing_sub").join("safe.db");

            // 公開ツリーとは無関係なリンク経由の未作成親ディレクトリ設定は正常に通ること
            cfg.validate_static_dir_safety()
                .expect("公開ツリー外のリンク先実体設定を事前チェックで誤拒否してはいけません");

            let ctx = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
                .await
                .expect("確定実体が公開ツリー外の正常設定は起動できるべきです");
            let expected_real = crate::config::resolve_normalized_path(
                &outside_nested.join("missing_sub").join("safe.db"),
            );
            assert_eq!(ctx.state.config.db_path, expected_real);
            assert!(expected_real.is_file(), "確定実体側に DB ファイルが作成されるべきです");
            ctx.state.pool.close().await;
            drop(ctx);

            // Unix では `..` がリンク展開後に評価されるため、仮の字句候補 (alias_root/decoy.db) に
            // ディレクトリが存在しても事前チェックで誤拒否せず outside_root/decoy.db で起動できることも検証する
            #[cfg(unix)]
            {
                let decoy_dir = alias_root.join("decoy.db");
                std::fs::create_dir_all(&decoy_dir).unwrap();
                cfg.db_path = link_dir
                    .join("missing_sub_2")
                    .join("..")
                    .join("..")
                    .join("decoy.db");
                cfg.validate_static_dir_safety().expect(
                    "仮の字句候補と確定実体が異なる正常設定を事前チェックで誤拒否してはいけません",
                );
                let ctx2 = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
                    .await
                    .expect("確定実体が outside_root/decoy.db の正常設定は起動できるべきです");
                let expected_decoy_real =
                    crate::config::resolve_normalized_path(&outside_root.join("decoy.db"));
                assert_eq!(ctx2.state.config.db_path, expected_decoy_real);
                assert!(decoy_dir.is_dir(), "仮候補側のディレクトリは影響を受けないべきです");
                ctx2.state.pool.close().await;
                drop(ctx2);
            }
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    // 5) 静的配信ツリー内に外部機密ファイルへのリンクが置かれても、
    //    静的配信は許可された公開ツリー実体配下に限定して 404 で遮断し、
    //    公開ツリー配下を経由する DB パス指定も本番モードで拒否すること
    {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use tower::ServiceExt;

        let (temp_dir, mut cfg) = temp_bootstrap_config("static_containment_blocks_external_links");
        let static_dir = temp_dir.join("public");
        let assets_dir = static_dir.join("assets");
        let secret_dir = temp_dir.join("secret_outside");
        std::fs::create_dir_all(&assets_dir).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::write(static_dir.join("index.html"), "<html><title>Test</title></html>").unwrap();
        std::fs::write(static_dir.join("ok.txt"), "public-ok").unwrap();
        std::fs::write(assets_dir.join("app.js"), "console.log('ok');").unwrap();
        std::fs::write(secret_dir.join("secret.txt"), "TOP-SECRET").unwrap();

        // 通常配信・assets・正当な SPA フォールバックはリンク作成の成否と独立して常時検証する
        cfg.dev_mode = false;
        cfg.static_dir = static_dir.clone();
        let ctx = bootstrap_server_with_clock(cfg.clone(), move || fixed_now)
            .await
            .unwrap();
        let app = build_app_router(Arc::clone(&ctx.state));

        let ok_resp = app
            .clone()
            .oneshot(Request::builder().uri("/ok.txt").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let asset_ok = app
            .clone()
            .oneshot(Request::builder().uri("/assets/app.js").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(asset_ok.status(), StatusCode::OK);

        let spa_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/diplomacy/nonexistent-route")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            spa_resp.status(),
            StatusCode::OK,
            "通常のファイル不存在は正当な SPA フォールバック (200) を維持すべきです"
        );

        let missing_asset = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/assets/missing-chunk.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            missing_asset.status(),
            StatusCode::NOT_FOUND,
            "存在しない /assets/* は 404 を返すべきです"
        );

        let pub_link = static_dir.join("escape");
        let asset_link = assets_dir.join("escape");
        let make_dir_link = |target: &std::path::Path, link: &std::path::Path| -> bool {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link).is_ok()
            }
            #[cfg(windows)]
            {
                std::process::Command::new("cmd")
                    .args([
                        "/C",
                        "mklink",
                        "/J",
                        &link.to_string_lossy(),
                        &target.to_string_lossy(),
                    ])
                    .output()
                    .is_ok_and(|o| o.status.success())
            }
        };

        if make_dir_link(&secret_dir, &pub_link) && make_dir_link(&secret_dir, &asset_link) {
            // 公開ツリー内のリンク経由で DB パスを指定する構成は本番モードで拒否されること
            let mut linked_db_cfg = cfg.clone();
            linked_db_cfg.dev_mode = false;
            linked_db_cfg.static_dir = static_dir.clone();
            linked_db_cfg.db_path = pub_link.join("nested").join("seiryokuzu.db");
            let err = bootstrap_server_with_clock(linked_db_cfg, move || fixed_now)
                .await
                .err()
                .expect("公開ツリー内リンク経由の DB パスは本番モードで拒否されるべきです");
            assert!(err.contains("SEIRYOKUZU_STATIC_DIR"), "想定外エラー: {err}");

            for blocked_uri in ["/escape/secret.txt", "/assets/escape/secret.txt"] {
                let resp = app
                    .clone()
                    .oneshot(Request::builder().uri(blocked_uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::NOT_FOUND,
                    "公開ツリー外リンク ({blocked_uri}) は 404 で遮断されるべきです"
                );
            }
        }

        ctx.state.pool.close().await;
        drop(ctx);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
#[tokio::test]
async fn bootstrap_server_rejects_resumed_season_with_missing_board_before_writing() {
    let (temp_dir, cfg) = temp_bootstrap_config("missing_board_resume");
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let sid = ctx.state.current_season_id();
    let now = db::now_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'alice', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, ?, 'Alpha', 1, 1, 10, 1, 1, ?)")
        .bind(sid)
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO faction_members (faction_id, user_id, joined_at) VALUES (1, 1, ?)")
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    let boot_epoch_before = db::load_setting(&ctx.state.pool, "server_boot_epoch").await;
    // 既存シーズンの盤面データのみ欠損した不完全復元DBを模擬する
    sqlx::query("DELETE FROM chunks WHERE season_id = ?").bind(sid).execute(&ctx.state.pool).await.unwrap();
    sqlx::query("DELETE FROM season_map_meta WHERE season_id = ?").bind(sid).execute(&ctx.state.pool).await.unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("既存期の盤面欠損DBは起動を拒否すべきです"),
        Err(e) => e,
    };
    assert!(err.contains("盤面データ") && err.contains("欠落"), "{err}");

    // DB が書き換えられていないことを検証する
    let verify_pool = db::init_db(&cfg.db_path).await.unwrap();
    assert_eq!(db::load_setting(&verify_pool, "server_boot_epoch").await, boot_epoch_before);
    let user_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = 1")
        .fetch_one(&verify_pool)
        .await
        .unwrap();
    assert_eq!(user_fid, 1, "ユーザーの所属勢力が自動修復で書き換えられてはいけません");
    let (terr, extinct): (i64, i64) = sqlx::query_as(
        "SELECT territory_count, is_extinct FROM factions WHERE id = 1",
    )
    .fetch_one(&verify_pool)
    .await
    .unwrap();
    assert_eq!((terr, extinct), (10, 0), "勢力統計が書き換えられてはいけません");
    let chunk_count: i64 = sqlx::query_scalar("SELECT count(*) FROM chunks WHERE season_id = ?")
        .bind(sid)
        .fetch_one(&verify_pool)
        .await
        .unwrap();
    assert_eq!(chunk_count, 0, "新規盤面が書き込まれてはいけません");
    verify_pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_rejects_missing_season_id_with_operational_data_before_writing() {
    let (temp_dir, cfg) = temp_bootstrap_config("missing_season_id_resume");
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let sid = ctx.state.current_season_id();
    let now = db::now_rfc3339();
    sqlx::query("INSERT INTO users (id, username, password_hash, ap, faction_id, created_at) VALUES (1, 'bob', 'h', 50, 1, ?)")
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO factions (id, season_id, name, color_id, leader_user_id, territory_count, core_count, ever_had_territory, created_at) VALUES (1, ?, 'Beta', 2, 1, 5, 1, 1, ?)")
        .bind(sid)
        .bind(&now)
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    let boot_epoch_before = db::load_setting(&ctx.state.pool, "server_boot_epoch").await;
    // シーズンIDだけが欠損した状態を模擬する
    sqlx::query("DELETE FROM game_settings WHERE key = 'last_active_season_id'")
        .execute(&ctx.state.pool)
        .await
        .unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("シーズンID欠損かつ稼働済みデータ残存DBは起動を拒否すべきです"),
        Err(e) => e,
    };
    assert!(err.contains("last_active_season_id が欠落"), "{err}");

    let verify_pool = db::init_db(&cfg.db_path).await.unwrap();
    assert_eq!(db::load_setting(&verify_pool, "last_active_season_id").await, None);
    assert_eq!(db::load_setting(&verify_pool, "server_boot_epoch").await, boot_epoch_before);
    let user_fid: i64 = sqlx::query_scalar("SELECT faction_id FROM users WHERE id = 1")
        .fetch_one(&verify_pool)
        .await
        .unwrap();
    assert_eq!(user_fid, 1, "ユーザーの所属勢力が初回扱いでリセットされてはいけません");
    verify_pool.close().await;
    let _ = std::fs::remove_dir_all(&temp_dir);
}
#[tokio::test]
async fn bootstrap_server_can_retry_after_first_boot_vapid_config_failure() {
    let (temp_dir, mut cfg) = temp_bootstrap_config("first_boot_retry");
    // 初回起動途中で VAPID 鍵設定エラーにより失敗させる
    cfg.vapid_private_key = Some("invalid-vapid-key".into());
    let err = match bootstrap_server(cfg.clone()).await {
        Ok(_) => panic!("不正なVAPID鍵での初回起動は失敗すべきです"),
        Err(e) => e,
    };
    assert!(err.contains("VAPID"), "{err}");

    // 失敗後に server_boot_epoch が先行保存されていないこと
    let check_pool = db::init_db(&cfg.db_path).await.unwrap();
    assert_eq!(db::load_setting(&check_pool, "server_boot_epoch").await, None);
    check_pool.close().await;

    // 設定を修正して再起動すれば正常に初回起動できること
    cfg.vapid_private_key = None;
    let ctx = bootstrap_server(cfg.clone())
        .await
        .expect("設定修正後の初回再試行が成功すること");
    assert_eq!(
        db::load_setting(&ctx.state.pool, "server_boot_epoch").await.as_deref(),
        Some("1")
    );
    assert_eq!(
        db::load_setting(&ctx.state.pool, "last_active_season_id").await.as_deref(),
        Some("1")
    );
    ctx.state.pool.close().await;
    drop(ctx);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn bootstrap_push_disabled_flag_suppresses_worker_and_default_enables_it() {
    let (temp_dir, cfg_disabled) = temp_bootstrap_config("push_disabled_true");
    let ctx_dis = bootstrap_server_with_clock_and_push_flag(cfg_disabled, Utc::now, true)
        .await
        .expect("push_disabled=true で起動できること");
    assert!(ctx_dis.state.push_disabled.load(std::sync::atomic::Ordering::Acquire));
    let bg_dis = crate::runtime::tasks::spawn_all(&ctx_dis);
    assert_eq!(
        ctx_dis.state.enqueue_push_to_users(&[1], "t", "b", "war", "tag"),
        0,
        "抑止時は Web Push ジョブを投入しないこと"
    );
    ctx_dis.state.trigger_shutdown();
    let _ = tokio::join!(bg_dis.task1, bg_dis.task2, bg_dis.task3, bg_dis.task4, bg_dis.task5, bg_dis.task6);
    ctx_dis.state.pool.close().await;
    drop(ctx_dis);

    let (temp_dir2, cfg_enabled) = temp_bootstrap_config("push_disabled_false");
    let ctx_en = bootstrap_server_with_clock_and_push_flag(cfg_enabled, Utc::now, false)
        .await
        .expect("既定(push_disabled=false)で起動できること");
    assert!(!ctx_en.state.push_disabled.load(std::sync::atomic::Ordering::Acquire));
    let bg_en = crate::runtime::tasks::spawn_all(&ctx_en);
    // 宛先購読者がない隔離DBのため実通知は送信されないが、キュー投入は通常通り有効
    assert_eq!(
        ctx_en.state.enqueue_push_to_users(&[99999], "t", "b", "war", "tag"),
        1,
        "既定時は Web Push ジョブを投入できること"
    );
    ctx_en.state.trigger_shutdown();
    let _ = tokio::join!(bg_en.task1, bg_en.task2, bg_en.task3, bg_en.task4, bg_en.task5, bg_en.task6);
    ctx_en.state.pool.close().await;
    drop(ctx_en);

    let _ = std::fs::remove_dir_all(&temp_dir);
    let _ = std::fs::remove_dir_all(&temp_dir2);
}

#[tokio::test]
async fn progressed_settlement_clock_or_gen_seq_without_season_id_is_rejected_without_modification() {
    // 1) 進行済み point_settlement_elapsed_ticks='7' のみ残る DB は初回起動扱いせず未変更で拒否
    let (temp_dir1, cfg1) = temp_bootstrap_config("progressed_elapsed_ticks");
    let pool1 = db::init_db(&cfg1.db_path).await.unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO game_settings (key, value, updated_at) VALUES ('point_settlement_elapsed_ticks', '7', '2026-01-01T00:00:00Z')",
    )
    .execute(&pool1)
    .await
    .unwrap();
    pool1.close().await;
    {
        use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
        let mut conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new().filename(&cfg1.db_path),
        )
        .await
        .unwrap();
        sqlx::query("PRAGMA journal_mode = DELETE")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
    }
    let before1 = std::fs::read(&cfg1.db_path).unwrap();
    let err1 = match bootstrap_server(cfg1.clone()).await {
        Ok(_) => panic!("進行済み決算時計の残存 DB は拒否されるべき"),
        Err(e) => e,
    };
    assert!(
        err1.contains("last_active_season_id") || err1.contains("シーズン"),
        "進行済み決算時計の残存 DB は拒否されるべき: {err1}"
    );
    assert!(
        std::fs::read(&cfg1.db_path).unwrap() == before1,
        "拒否時に DB バイトを変更しないべき"
    );

    // 2) 初期値 1 を超えた faction_member_gen_seq.next_gen=2 のみ残る DB も未変更で拒否
    let (temp_dir2, cfg2) = temp_bootstrap_config("progressed_gen_seq");
    let pool2 = db::init_db(&cfg2.db_path).await.unwrap();
    sqlx::query("UPDATE faction_member_gen_seq SET next_gen = 2 WHERE id = 1")
        .execute(&pool2)
        .await
        .unwrap();
    pool2.close().await;
    {
        use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
        let mut conn = SqliteConnection::connect_with(
            &SqliteConnectOptions::new().filename(&cfg2.db_path),
        )
        .await
        .unwrap();
        sqlx::query("PRAGMA journal_mode = DELETE")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
    }
    let before2 = std::fs::read(&cfg2.db_path).unwrap();
    let err2 = match bootstrap_server(cfg2.clone()).await {
        Ok(_) => panic!("進行済み加入採番値の残存 DB は拒否されるべき"),
        Err(e) => e,
    };
    assert!(
        err2.contains("last_active_season_id") || err2.contains("シーズン"),
        "進行済み加入採番値の残存 DB は拒否されるべき: {err2}"
    );
    assert!(
        std::fs::read(&cfg2.db_path).unwrap() == before2,
        "拒否時に DB バイトを変更しないべき"
    );

    // 3) 対照: 初期値のみ (elapsed='0', next_gen=1) の DB は初回途中失敗の再試行として起動成功
    let (temp_dir3, cfg3) = temp_bootstrap_config("initial_metadata_only");
    let pool3 = db::init_db(&cfg3.db_path).await.unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO game_settings (key, value, updated_at) VALUES ('point_settlement_elapsed_ticks', '0', '2026-01-01T00:00:00Z')",
    )
    .execute(&pool3)
    .await
    .unwrap();
    pool3.close().await;
    let ctx3 = bootstrap_server(cfg3).await.expect("初期値のみの DB は初回再試行できるべき");
    assert_eq!(ctx3.state.current_season_id(), 1);
    ctx3.state.pool.close().await;
    drop(ctx3);

    let _ = std::fs::remove_dir_all(&temp_dir1);
    let _ = std::fs::remove_dir_all(&temp_dir2);
    let _ = std::fs::remove_dir_all(&temp_dir3);
}

#[tokio::test]
async fn bootstrap_from_wal_backup_resumes_saved_season() {
    let (dir, cfg) = temp_bootstrap_config("wal_backup");
    let ctx = bootstrap_server(cfg.clone()).await.unwrap();
    let season = ctx.state.current_season_id();
    let snapshot = cfg.backup_dir.join("restore.db");
    db::save_setting(&ctx.state.pool, "restore_probe", "saved").await.unwrap();
    db::backup_database(&ctx.state.pool, &snapshot).await.unwrap();
    ctx.state.pool.close().await;
    drop(ctx);

    let (restore_dir, restore) = temp_bootstrap_config("wal_restore");
    std::fs::copy(snapshot, &restore.db_path).unwrap();
    let restored = bootstrap_server(restore).await.unwrap();
    assert!(restored.is_resumed_existing_season);
    assert_eq!(restored.state.current_season_id(), season);
    let pool = &restored.state.pool;
    assert_eq!(db::load_setting(pool, "restore_probe").await.as_deref(), Some("saved"));
    assert_eq!(sqlx::query_scalar::<_, String>("PRAGMA integrity_check").fetch_all(pool).await.unwrap(), ["ok"]);
    assert!(sqlx::query("PRAGMA foreign_key_check").fetch_all(pool).await.unwrap().is_empty());
    pool.close().await;
    drop(restored);
    std::fs::remove_dir_all(restore_dir).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

// 旧版の起動処理で作った DB と盤面・録画の正解データが必須。
#[tokio::test]
#[ignore = "python server/compat/verify_legacy.py から実行"]
async fn restore_legacy_game() {
    let fixture = PathBuf::from(std::env::var_os("WAL_GAME_FIXTURE").expect("旧版 fixture が必要です"));
    let season: i64 = std::fs::read_to_string(fixture.join("season")).unwrap().parse().unwrap();
    let (dir, cfg) = temp_bootstrap_config("legacy_restore");
    std::fs::copy(fixture.join("game.db"), &cfg.db_path).unwrap();
    let snapshot = cfg.backup_dir.join("legacy.db");
    let mut expected_ap = 17;
    let mut expected_points = 123;
    for pass in 0..3 {
        let ctx = bootstrap_server(cfg.clone()).await.unwrap();
        let state = &ctx.state;
        assert!(ctx.is_resumed_existing_season);
        assert_eq!(state.current_season_id(), season);
        assert_eq!(&*state.game_title.read(), "Legacy Game");
        {
            let b = state.board.read();
            assert_eq!(b.as_bytes_le().as_ref(), std::fs::read(fixture.join("board")).unwrap());
            assert_eq!(b.development_as_bytes(), std::fs::read(fixture.join("development")).unwrap());
        }
        let pool = &state.pool;
        let read = "SELECT u.username,u.ap,f.name,f.points FROM users u
            JOIN factions f ON u.faction_id=f.id AND f.leader_user_id=u.id
            JOIN faction_members m ON m.faction_id=f.id AND m.user_id=u.id
            WHERE u.id=7 AND f.id=5 AND f.season_id=?";
        let row: (String,i64,String,i64) = sqlx::query_as(read).bind(season).fetch_one(pool).await.unwrap();
        assert_eq!(row, ("legacy".into(),expected_ap,"Legacy".into(),expected_points));
        let gz: Vec<u8> = sqlx::query_scalar("SELECT snapshot_gz FROM timelapse_frames WHERE season_id=? AND tick_number=0 ORDER BY id LIMIT 1")
            .bind(season).fetch_one(pool).await.unwrap();
        assert_eq!(crate::timelapse::decompress_gzip_bounded(&gz, 64<<20).unwrap(), std::fs::read(fixture.join("frame")).unwrap());
        assert_eq!(sqlx::query_scalar::<_,String>("PRAGMA integrity_check").fetch_all(pool).await.unwrap(), ["ok"]);
        assert!(sqlx::query("PRAGMA foreign_key_check").fetch_all(pool).await.unwrap().is_empty());
        if pass == 0 {
            *state.phase_override.write() = Some(SeasonPhase::Active);
            state.game_rules.write().point_settlement_interval_ticks = 10;
            assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 9);
            state.execute_hourly_tick(false).await.unwrap();
            assert_eq!(state.point_settlement_elapsed_ticks.load(Ordering::Acquire), 0);
            let (_,ap,_,points): (String,i64,String,i64) = sqlx::query_as(read).bind(season).fetch_one(pool).await.unwrap();
            assert!(ap > expected_ap);
            assert_eq!(points, expected_points + 10);
            expected_ap = ap;
            expected_points = points;
            db::backup_database(pool, &snapshot).await.unwrap();
        }
        assert_eq!(db::checkpoint_wal_truncate(pool).await.unwrap().0, 0);
        pool.close().await;
        drop(ctx);
        if pass == 0 {
            std::fs::rename(&cfg.db_path, dir.join("original.db")).unwrap();
            std::fs::copy(&snapshot, &cfg.db_path).unwrap();
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn late_allies_restart_restores_port_before_first_tick() {
    let schedule = SeasonSchedule::from_rules(crate::board::GameRulesConfig::default());
    let now = season::cycle_start_utc(1, schedule) + chrono::Duration::hours(1);
    for (phase, scheduled) in [
        (SeasonPhase::Active, false),
        (SeasonPhase::Frozen, false),
        (SeasonPhase::Preparation, false),
        (SeasonPhase::Frozen, true),
    ] {
        let (dir,cfg) = temp_bootstrap_config("late_defense");
        let ctx=bootstrap_server_with_clock(cfg.clone(),||now).await.unwrap();
        let state=&ctx.state;
        let sid=state.current_season_id();
        let center={
            let mut b=state.board.write();
            let center=b.idx(6,6);
            for y in 4..=7 {
                for x in 5..=7 {
                    let idx=b.idx(x,y);
                    let fid=match (x,y) { (6,6)=>2, (6,4)=>1, _=>3 };
                    b.cells[idx]=Default::default();
                    if (x,y)!=(6,5) {
                        b.cells[idx].terrain=1;
                        b.cells[idx].layers=1;
                        b.cells[idx].color_id=fid as u8;
                        b.cells[idx].faction_id=fid;
                        b.cells[idx].set_core(fid!=2);
                    }
                    b.mark_chunk_dirty(x,y);
                }
            }
            center
        };
        state.flush_dirty_chunks().await.unwrap();
        let mut tx=state.pool.begin().await.unwrap();
        for sql in [
            "INSERT INTO users(id,username,password_hash,faction_id,created_at)
             SELECT value,value,'h',value,'2026' FROM json_each('[1,2,3]')",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT value,?1,value,value,value,'2026' FROM json_each('[1,2,3]')",
            "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'2026'),(2,2,'2026'),(3,3,'2026')",
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,?1,'X',1)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(?1,1,1)",
        ] {
            let mut query=sqlx::query(sql);
            if sql.contains("?1") { query=query.bind(sid); }
            query.execute(&mut *tx).await.unwrap();
        }
        db::wars::declare(&mut tx,sid,3,1,"2026").await.unwrap();
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(?,1,2)")
            .bind(sid).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO cell_encirclement(season_id,cell_idx,owner_faction_id,ticks) VALUES(?,?,2,9)")
            .bind(sid).bind(center as i64).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        if phase != SeasonPhase::Active {
            crate::api::apply_phase_override_change_at(state,Some(phase),now).await.unwrap();
        }
        state.pool.close().await;
        drop(ctx);
        let restored=bootstrap_server_with_clock(cfg,||now).await.unwrap();
        let state=&restored.state;
        assert!(restored.is_resumed_existing_season);
        if phase != SeasonPhase::Active {
            assert_eq!(state.board.read().cell_encirclement[&center].ticks,9);
            assert_eq!(db::wars::load_pairs(&state.pool,sid).await.unwrap().len(),1);
            if scheduled {
                crate::api::apply_phase_override_change_at(state,Some(SeasonPhase::Preparation),now).await.unwrap();
                let due = season::cycle_start_utc(2, schedule);
                assert!(state.release_preparation_override_if_due(due).await.unwrap());
                assert!(!state.release_preparation_override_if_due(due).await.unwrap());
                assert_eq!(state.phase_at(due), SeasonPhase::Active);
            } else {
                crate::api::apply_phase_override_change_at(state,Some(SeasonPhase::Active),now).await.unwrap();
            }
        }
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM timelapse_events WHERE kind='war_joined'")
            .fetch_one(&state.pool).await.unwrap(),1);
        assert_eq!(db::wars::load_pairs(&state.pool,sid).await.unwrap().len(),2);
        assert!(!state.board.read().cell_encirclement.contains_key(&center));
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM cell_encirclement WHERE cell_idx=?")
            .bind(center as i64).fetch_one(&state.pool).await.unwrap(),0);
        state.pool.close().await;
        drop(restored);
        let _=std::fs::remove_dir_all(dir);
    }
}

use super::tasks::{parse_hour_key, parse_minute_key};
use crate::config::Config;
use crate::db;
use crate::map_gen::{derive_season_seed, MapGenParams};
use crate::season::{self, compute_cycle_id, SeasonPhase, SeasonSchedule};
use crate::state::AppState;
use chrono::Utc;
use rand::Rng;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing::{info, warn};

/// サーバー起動初期化で構築された実行コンテキスト
pub struct StartupContext {
    pub state: Arc<AppState>,
    pub checkpoint: Arc<tokio::sync::Notify>,
    pub is_resumed_existing_season: bool,
    pub init_last_tick_hour: Option<(i64, u32)>,
    pub init_last_tick_minute: Option<i64>,
    pub db_lock: Option<db::DbProcessLock>,
}

async fn load_setting_parsed<T>(
    pool: &sqlx::SqlitePool,
    key: &str,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<Option<T>, String> {
    match db::load_setting_strict(pool, key).await {
        Ok(Some(v)) => parse(&v)
            .map(Some)
            .ok_or_else(|| format!("{} の値が不正です ({:?})", key, v)),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("{} の読み込みに失敗しました: {}", key, e)),
    }
}

/// DB 初期化・設定ロード・盤面構築/復元・シーズン切替・起動時整合性リカバリを実行する
pub async fn bootstrap_server(config: Config) -> Result<StartupContext, String> {
    bootstrap_server_with_clock(config, Utc::now).await
}

pub(super) async fn bootstrap_server_with_clock(
    mut config: Config,
    clock: impl Fn() -> chrono::DateTime<Utc>,
) -> Result<StartupContext, String> {
    config.validate_db_path_for_runtime()?;
    // DB実体パスを一度確定し、静的配信・バックアップ先の安全検査・排他ロック・SQLite・一時掃除で同一パスを共有する
    let resolved_db = db::resolve_runtime_db_path_checked(&config.db_path, true)?;
    config.validate_static_dir_safety_for_resolved(resolved_db.as_path())?;
    // 同一DBの複数プロセス同時起動を防ぐため、DB初期化や一時ファイル掃除の前に排他ロックを取得する
    let db_lock = Some(db::acquire_db_process_lock_resolved(&resolved_db)?);
    let turnstile_client = crate::turnstile::build_turnstile_http_client()
        .map_err(|e| format!("Turnstile 用 HTTP クライアントの初期化に失敗しました: {e}"))?;
    let (pool, checkpoint) =
        db::init_db_with_synchronous_resolved(&resolved_db, config.db_synchronous_full)
            .await
            .map_err(|e| format!("SQLite データベース初期化に失敗しました: {}", e))?;
    config.db_path = resolved_db.into_path_buf();
    if config.db_path != std::path::Path::new(":memory:") {
        match db::load_backup_owner_id(&pool).await {
            Ok(Some(owner_id)) => {
                db::cleanup_stale_backup_temps_on_startup_for_owner(
                    &config.backup_dir,
                    &config.db_path,
                    &owner_id,
                    config.backup_instance_id.as_deref(),
                );
            }
            Ok(None) => {}
            Err(e) => warn!("backup_owner_id 読込失敗のため一時ファイル掃除をスキップします: {}", e),
        }
    }

    // 盤面初期化・DB書き込み前にシステム時刻の巻き戻りチェックと手動フェーズ延長状態・全設定の検証を実施する（DBエラー・形式破損時は起動中断）
    let recorded_season_id = load_setting_parsed(&pool, "last_active_season_id", parse_positive_i64).await?;
    let recorded_cycle_id = load_setting_parsed(&pool, "last_active_cycle_id", parse_positive_i64).await?;
    let phase_override =
        load_setting_parsed(&pool, "phase_override", |v| SeasonPhase::from_str_name(v.trim())).await?;
    let saved_prep_auto_start_at =
        load_setting_parsed(&pool, "prep_auto_start_at", parse_non_negative_i64).await?;
    let prep_auto_start_at = if phase_override == Some(SeasonPhase::Preparation) {
        saved_prep_auto_start_at
            .filter(|&ts| ts > 0)
            .ok_or("準備フェーズの prep_auto_start_at が未設定です")?
    } else {
        0
    };
    let auto_frozen_season_id =
        load_setting_parsed(&pool, "auto_frozen_season_id", parse_non_negative_i64).await?;
    let saved_endgame_boost = match db::load_setting_strict(&pool, "endgame_boost_active").await {
        Ok(Some(v)) => match v.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => {
                warn!("endgame_boost_active の値が不正です ({:?})。現在状態から再計算します", v);
                None
            }
        },
        Ok(None) => None,
        Err(e) => return Err(format!("endgame_boost_active の読み込みに失敗しました: {}", e)),
    };
    let saved_synced_phase = match db::load_setting_strict(&pool, "last_synced_phase").await {
        Ok(Some(v)) => match season::parse_synced_phase_setting(&v) {
            Some(parsed) => Some(parsed),
            None => {
                warn!("last_synced_phase の値が不正です ({:?})。現在状態から再同期します", v);
                None
            }
        },
        Ok(None) => None,
        Err(e) => return Err(format!("last_synced_phase の読み込みに失敗しました: {}", e)),
    };

    let ap_config = db::load_ap_config(&pool).await?;
    let cost_config = db::load_cost_config(&pool).await?;
    let previous_rules = db::load_game_rules(&pool).await?;

    let schedule = SeasonSchedule::from_rules(previous_rules);
    let wall_cycle_id = compute_cycle_id(clock(), schedule);
    if recorded_season_id.is_none() && has_persistent_db_data(&pool).await? {
        return Err(
            "既存データが存在するDBで last_active_season_id が欠落しているため、初回起動としての初期化を行わず起動を中止しました。バックアップからDBを復元してください"
                .to_string(),
        );
    }
    if recorded_season_id.is_none() {
        ensure_fresh_db_without_operational_data(&pool, recorded_cycle_id).await?;
    }
    let startup_season = resolve_startup_season(
        recorded_season_id,
        recorded_cycle_id,
        wall_cycle_id,
        phase_override,
    )?;
    let season_id = startup_season.season_id;
    let season_cycle_id = startup_season.season_cycle_id;
    let game_rules = previous_rules.for_cycle(recorded_cycle_id.unwrap_or(1), season_cycle_id);
    let mut is_resumed_existing_season = startup_season.is_resumed_existing_season;
    if startup_season.rollover_deferred {
        info!(
            "手動フェーズ固定中のためシーズン切替を保留し、継続シーズン ({}) で起動します (壁時計サイクル: {})",
            season_id, wall_cycle_id
        );
    }
    let reset = load_setting_parsed(&pool, "map_regenerated_at", |v| {
        chrono::DateTime::from_timestamp(v.parse().ok()?, 0)
    }).await?;
    let tick_catchup_min_minute =
        load_setting_parsed(&pool, "tick_catchup_min_minute", parse_minute_key).await?;
    let manual_tick_offset = load_setting_parsed(&pool, "manual_tick_offset", |v| v.trim().parse::<u32>().ok()).await?;
    let point_settlement_elapsed_ticks = load_setting_parsed(&pool, "point_settlement_elapsed_ticks", |v| v.trim().parse::<u16>().ok()).await?;
    let faction_name_max_len = db::load_faction_name_max_len(&pool).await?;
    let game_title = db::load_game_title(&pool).await?;
    let point_unit = db::load_point_unit(&pool).await?;
    let mut init_last_tick_hour = load_setting_parsed(&pool, "last_tick_hour", parse_hour_key).await?;
    let mut init_last_tick_minute =
        load_setting_parsed(&pool, "last_tick_minute", parse_minute_key).await?;

    let (board, map_params, mut pending_board_chunks) =
        match db::load_existing_board_only(&pool, season_id).await? {
            Some((board, params)) => (board, params, None),
            None if is_resumed_existing_season => {
                return Err(format!(
                    "既存シーズン (season_id={}) の盤面データ（season_map_meta / chunks）が欠落しているため起動を中止しました。新規盤面での上書きは行いません。バックアップからDBを復元してください",
                    season_id
                ));
            }
            None => {
                // DB への永続化は後の記録・初期化 TX と単一トランザクションで原子的に行うため、ここではインメモリ生成のみ行う
                let seed = config
                    .map_seed
                    .map(|base| derive_season_seed(base, season_id))
                    .unwrap_or_else(|| rand::thread_rng().gen_range(1..=(1u64 << 50)));
                let prev_params = match recorded_season_id {
                    Some(prev_sid) if prev_sid != season_id => {
                        match db::load_map_meta(&pool, prev_sid).await {
                            Ok(meta_opt) => meta_opt,
                            Err(e) => {
                                warn!(
                                    "前シーズン ({}) のマップ設定読み込みに失敗したため規定値を使用します: {}",
                                    prev_sid, e
                                );
                                None
                            }
                        }
                    }
                    _ => None,
                };
                let params = match prev_params {
                    Some(prev) => prev.with_seed(seed),
                    None => MapGenParams::default_with_seed(seed),
                };
                let params_for_gen = params;
                let board =
                    tokio::task::spawn_blocking(move || db::build_new_board_in_memory(&params_for_gen))
                        .await
                        .map_err(|e| format!("盤面生成タスクがパニックしました: {}", e))?
                        .map_err(|e| format!("初期盤面の生成に失敗しました: {}", e))?;
                let _ = board.take_dirty_chunks();
                let chunks: Vec<Vec<u8>> = (0..board.total_chunks)
                    .map(|chunk_id| board.extract_chunk_bytes(chunk_id))
                    .collect();
                (board, params, Some(chunks))
            }
        };

    // 管理者パスワード・ID・dev_mode の変更または管理者ログイン無効化を検知したら既存管理者セッションをすべて失効する
    reconcile_admin_sessions_on_startup(&pool, &config).await?;

    // Config をムーブし、AppState の構築時で管理者パスワードをハッシュ化後に平文を即座に消去する
    let mut state = Arc::new(AppState::with_turnstile_client(
        config, pool, board, map_params, season_id, turnstile_client,
    ));
    state
        .init_vapid_keys()
        .await
        .map_err(|e| format!("Web Push VAPID 鍵の初期化に失敗しました: {}", e))?;
    if crate::config::is_push_disabled_env() {
        state.push_disabled.store(true, Ordering::Release);
        warn!("SEIRYOKUZU_DISABLE_PUSH=1 のため Web Push 送信を抑止します");
    }
    // 初回起動時は盤面・シーズン情報と同一トランザクションで起動エポックを確定し、
    // 途中失敗（設定ミス等）の後に server_boot_epoch だけが残って再試行不能になるのを防ぐ。
    if recorded_season_id.is_some() {
        match advance_server_boot_epoch(&state.pool).await {
            Ok(boot_epoch) => {
                state.init_snapshot_version_for_boot(boot_epoch);
                info!("サーバー起動エポックを初期化しました: boot_epoch={}", boot_epoch);
            }
            Err(e) => return Err(format!("サーバー起動エポックの初期化に失敗しました: {}", e)),
        }
    }
    if !state.config.dev_mode && state.config.vapid_private_key.is_none() {
        warn!("本番モードで SEIRYOKUZU_VAPID_PRIVATE_KEY が未設定のため、自動生成された VAPID 秘密鍵が SQLite（および DB バックアップ）に保存されます。環境変数からの外部注入を推奨します");
    }
    if state.admin_password_hash.is_none() {
        warn!("SEIRYOKUZU_ADMIN_PASS が未設定のため、管理者ログインは無効化されています");
    }
    *state.ap_config.write() = ap_config;
    *state.cost_config.write() = cost_config;
    *state.game_rules.write() = game_rules;
    state
        .season_cycle_id
        .store(season_cycle_id, Ordering::Release);
    *state.phase_override.write() = phase_override;
    state.prep_auto_start_at.store(prep_auto_start_at, Ordering::Release);
    if let Some(v) = auto_frozen_season_id {
        state.auto_frozen_season_id.store(v, Ordering::Release);
    }
    *state.map_regenerated_at.write() = reset;
    if is_resumed_existing_season {
        *state.tick_catchup_min_minute.write() = tick_catchup_min_minute;
    }
    if let Some(offset) = manual_tick_offset {
        *state.manual_tick_offset.write() = offset;
    }
    if let Some(elapsed) = point_settlement_elapsed_ticks {
        state.point_settlement_elapsed_ticks.store(elapsed, Ordering::Release);
    }
    state
        .faction_name_max_len
        .store(faction_name_max_len, Ordering::Release);
    *state.game_title.write() = game_title;
    *state.point_unit.write() = point_unit;

    // サーバー停止中にシーズン切替を跨いだ場合の全ユーザー・セッション・勢力・外交リセットおよび盤面永続化（単一トランザクションで原子的に実行）
    match recorded_season_id {
        Some(prev_sid) if prev_sid < season_id => {
            // 起動時シーズン切替でアーカイブする前に旧シーズンの未確定撮影を順序どおり確定する
            state
                .drain_pending_timelapse_captures_for_season_on_startup(prev_sid)
                .await
                .map_err(|e| format!("起動時シーズン切替前の未確定タイムラプス確定エラー: {}", e))?;
            let (tl_board_width, tl_board_height, tl_raw_bytes) = {
                let board = state.board.read();
                (board.width, board.height, board.as_bytes_le().into_owned())
            };
            let (tl_raw_arc, tl_initial_gz) =
                crate::state::compress_initial_timelapse_frame(tl_raw_bytes).await?;
            let mut tx = db::begin_immediate(&state.pool)
                .await
                .map_err(|e| format!("起動時シーズン切替トランザクション開始エラー: {}", e))?;
            if let Some(chunk_blobs) = pending_board_chunks.take() {
                db::persist_board_chunks_in_tx(&mut tx, season_id, &map_params, &chunk_blobs)
                    .await
                    .map_err(|e| format!("起動時シーズン切替盤面永続化エラー: {}", e))?;
            }
            let rollover_now = clock();
            let start_phase =
                season::compute_phase_jst_for_cycle(rollover_now, season_cycle_id, schedule);
            let start_boost = state.initial_endgame_boost(start_phase, game_rules.max_ticks);
            let catchup_min_minute = super::tasks::next_minute_after(rollover_now);
            let recovered_prev_logs =
                crate::ws::recover_pending_batch_logs_in_tx(&mut tx, prev_sid).await?;
            db::archive_timelapse_in_tx(&mut tx, prev_sid, recorded_cycle_id.ok_or("last_active_cycle_id が未設定です")?, previous_rules)
                .await.map_err(|e| format!("起動時タイムラプスのアーカイブ失敗: {}", e))?;
            if game_rules != previous_rules {
                db::save_game_rules_tx(&mut tx, &game_rules).await?;
            }
            db::finalize_season_rollover_in_tx(
                &mut tx,
                season_id,
                season_cycle_id,
                start_phase,
                start_boost,
                rollover_now,
                catchup_min_minute,
            )
                .await?;
            let initial_frame_id = crate::state::insert_initial_timelapse_frame_in_tx(
                &mut tx,
                season_id,
                tl_board_width,
                tl_board_height,
                &tl_raw_arc,
                &tl_initial_gz,
                game_rules.max_layers,
                game_rules.assimilation_required_ticks,
            )
            .await?;
            tx.commit()
                .await
                .map_err(|e| format!("起動時シーズン切替トランザクションコミットエラー: {}", e))?;
            if recovered_prev_logs > 0 {
                info!(
                    "起動時シーズン切替前に前シーズン ({}) の未公開一括塗りログ {} 件を確定公開しました",
                    prev_sid, recovered_prev_logs
                );
            }

            // DB コミット成功後にメモリ上の状態を同期し、確定済み初期フレームを直前状態へ登録する
            {
                let mut tl_guard = state.timelapse_write_lock.lock().await;
                state.record_committed_initial_timelapse_state(
                    &mut tl_guard,
                    season_id,
                    state.map_generation.load(Ordering::Acquire),
                    tl_board_width,
                    tl_board_height,
                    initial_frame_id,
                    tl_raw_arc,
                );
            }
            *state.manual_tick_offset.write() = 0;
            state.point_settlement_elapsed_ticks.store(0, Ordering::Release);
            *state.map_regenerated_at.write() = Some(rollover_now);
            *state.tick_catchup_min_minute.write() = Some(catchup_min_minute);
            state.auto_frozen_season_id.store(0, Ordering::Release);
            state.endgame_boost_active.store(start_boost, Ordering::Release);
            *state.phase_override.write() = None;
            state.prep_auto_start_at.store(0, Ordering::Release);
            init_last_tick_hour = None;
            init_last_tick_minute = None;
            state.record_synced_phase(season_id, start_phase);
            info!(
                "起動時シーズン切替を完了 ({} -> {}): 全ユーザー・セッション・勢力・外交をリセットしました",
                prev_sid,
                season_id
            );
        }
        None => {
            let (tl_board_width, tl_board_height, tl_raw_bytes) = {
                let board = state.board.read();
                (board.width, board.height, board.as_bytes_le().into_owned())
            };
            let (tl_raw_arc, tl_initial_gz) =
                crate::state::compress_initial_timelapse_frame(tl_raw_bytes).await?;
            let mut tx = match db::begin_immediate(&state.pool).await {
                Ok(tx) => tx,
                Err(e) => {
                    return Err(format!("初回起動設定・ログ記録トランザクション開始エラー: {}", e));
                }
            };
            if let Some(chunk_blobs) = pending_board_chunks.take() {
                if let Err(e) = db::persist_board_chunks_in_tx(
                    &mut tx,
                    season_id,
                    &map_params,
                    &chunk_blobs,
                )
                .await
                {
                    return Err(format!("初回起動盤面永続化エラー: {}", e));
                }
            }
            let season_id_str = season_id.to_string();
            let cycle_id_str = season_cycle_id.to_string();
            if game_rules != previous_rules {
                db::save_game_rules_tx(&mut tx, &game_rules).await?;
            }
            let init_now = clock();
            // 初回盤面の生成前に経過した分は終盤判定にも含めない。
            *state.map_regenerated_at.write() = Some(init_now);
            *state.manual_tick_offset.write() = 0;
            state.point_settlement_elapsed_ticks.store(0, Ordering::Release);
            let reset_str = init_now.timestamp().to_string();
            let init_phase = state.phase_at(init_now);
            let init_boost = state.initial_endgame_boost(init_phase, game_rules.max_ticks);
            let init_boost_str = if init_boost { "1" } else { "0" };
            let synced_phase_str = season::format_synced_phase_setting(season_id, init_phase);
            let catchup_min_minute = super::tasks::next_minute_after(init_now);
            let catchup_min_str = catchup_min_minute.to_string();
            for (key, val) in [
                ("last_active_season_id", season_id_str.as_str()),
                ("last_active_cycle_id", cycle_id_str.as_str()),
                ("map_regenerated_at", reset_str.as_str()),
                ("manual_tick_offset", "0"),
                ("point_settlement_elapsed_ticks", "0"),
                ("endgame_boost_active", init_boost_str),
                ("last_synced_phase", synced_phase_str.as_str()),
                ("tick_catchup_min_minute", catchup_min_str.as_str()),
            ] {
                if let Err(e) = db::save_setting_in_tx(&mut tx, key, val).await {
                    return Err(format!("初回起動設定({})の保存エラー: {}", key, e));
                }
            }
            let start_phase_label = match init_phase {
                SeasonPhase::Preparation => "準備",
                SeasonPhase::Active => "開催",
                SeasonPhase::Frozen => "凍結（結果発表）",
            };
            if let Err(e) = db::insert_player_log(
                &mut *tx,
                db::PlayerLogInput::new(season_id, 0, "システム", 0, "system", &format!("シーズン#{} 開始（{}）", season_cycle_id, start_phase_label)),
            )
            .await
            {
                return Err(format!("初回起動シーズン開始ログ記録エラー: {}", e));
            }
            let initial_frame_id = crate::state::insert_initial_timelapse_frame_in_tx(
                &mut tx,
                season_id,
                tl_board_width,
                tl_board_height,
                &tl_raw_arc,
                &tl_initial_gz,
                game_rules.max_layers,
                game_rules.assimilation_required_ticks,
            )
            .await?;
            let boot_epoch = advance_server_boot_epoch_in_tx(&mut tx)
                .await
                .map_err(|e| format!("サーバー起動エポックの初期化に失敗しました: {}", e))?;
            if let Err(e) = tx.commit().await {
                return Err(format!("初回起動設定・ログ記録トランザクションコミットエラー: {}", e));
            }
            state.init_snapshot_version_for_boot(boot_epoch);
            info!("サーバー起動エポックを初期化しました: boot_epoch={}", boot_epoch);
            {
                let mut tl_guard = state.timelapse_write_lock.lock().await;
                state.record_committed_initial_timelapse_state(
                    &mut tl_guard,
                    season_id,
                    state.map_generation.load(Ordering::Acquire),
                    tl_board_width,
                    tl_board_height,
                    initial_frame_id,
                    tl_raw_arc,
                );
            }
            *state.tick_catchup_min_minute.write() = Some(catchup_min_minute);
            state.endgame_boost_active.store(init_boost, Ordering::Release);
            state.record_synced_phase(season_id, init_phase);
        }
        Some(_) => {
            if pending_board_chunks.take().is_some() {
                return Err(format!(
                    "既存シーズン (season_id={}) で未保存の新規盤面は永続化できません。バックアップからDBを復元してください",
                    season_id
                ));
            }
            reconcile_startup_endgame_boost(&state, saved_endgame_boost, clock()).await?;
            reconcile_startup_phase_transition(
                &state,
                saved_synced_phase,
                init_last_tick_minute,
                init_last_tick_hour,
                clock(),
            )
            .await?;
        }
    }

    // サーバー起動時の DB・盤面整合性リカバリ（不整合ユーザー・孤立メンバー/申請・幽霊領土・勢力統計の修復）
    if let Some(state_mut) = Arc::get_mut(&mut state) {
        if let Some(board_rw) = Arc::get_mut(&mut state_mut.board) {
            let board_mut = board_rw.get_mut();
            db::reconcile_board_and_db_on_startup(
                &state_mut.pool,
                season_id,
                board_mut,
                &ap_config,
            )
            .await?;
        } else {
            return Err("起動時整合性リカバリに失敗しました: Board の排他参照を取得できません".to_string());
        }
    } else {
        return Err("起動時整合性リカバリに失敗しました: AppState の排他参照を取得できません".to_string());
    }
    if is_resumed_existing_season {
        let recovered = crate::ws::recover_pending_batch_logs_on_startup(&state.pool, season_id).await?;
        if recovered > 0 {
            info!("未公開の一括塗りログ {} 件を起動時に復元公開しました", recovered);
        }
        match state.recover_pending_timelapse_captures_on_startup().await {
            Ok(tl_recovered) if tl_recovered > 0 => {
                info!("未確定のタイムラプス撮影 {} 件を起動時に復元確定しました", tl_recovered);
            }
            Ok(_) => {}
            Err(e) => {
                warn!("起動時の未確定タイムラプス復元に失敗しました: {}", e);
            }
        }

        // 停止中に自動開幕を過ぎた場合、旧盤面を公開する前に予約した期への同期と
        // その後のシーズン切替を通常運転と同じ順序で完了する。
        if phase_override == Some(SeasonPhase::Preparation)
            && state.release_preparation_override_if_due_with_clock(&clock).await?
            && state.check_season_rollover_with_clock(&clock).await?
        {
            is_resumed_existing_season = false;
            init_last_tick_hour = None;
            init_last_tick_minute = None;
        }
    }

    state.restore_access_stats().await
        .map_err(|e| format!("アクセス統計の復元に失敗しました: {e}"))?;

    Ok(StartupContext {
        checkpoint,
        state,
        is_resumed_existing_season,
        init_last_tick_hour,
        init_last_tick_minute,
        db_lock,
    })
}

/// `last_active_season_id` が未設定のとき、本当に初回起動の空DBか検証する。
/// 稼働済み設定や盤面・勢力・ユーザー等が残存する場合は、初回扱いによる破壊的書き換えを防ぐため起動を中断する。
async fn ensure_fresh_db_without_operational_data(
    pool: &sqlx::SqlitePool,
    recorded_cycle_id: Option<i64>,
) -> Result<(), String> {
    if let Some(cycle_id) = recorded_cycle_id {
        return Err(format!(
            "last_active_season_id が欠損していますが last_active_cycle_id ({cycle_id}) が残存しているため起動を中断します（不完全な復元DBの可能性があります）"
        ));
    }
    let existing_runtime_keys: Vec<String> = sqlx::query_scalar(
        "SELECT key FROM game_settings WHERE key IN (
            'last_active_cycle_id', 'last_synced_phase', 'endgame_boost_active',
            'phase_override', 'auto_frozen_season_id',
            'last_tick_hour', 'last_tick_minute', 'map_regenerated_at'
        ) ORDER BY key",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| format!("初回起動検査（game_settings）に失敗しました: {e}"))?;
    if !existing_runtime_keys.is_empty() {
        return Err(format!(
            "last_active_season_id が欠損していますが稼働済み設定 ({}) が残存しているため起動を中断します（不完全な復元DBの可能性があります）",
            existing_runtime_keys.join(", ")
        ));
    }
    let mut non_empty_tables: Vec<&'static str> = Vec::new();
    for table in [
        "season_map_meta",
        "chunks",
        "cell_painter_chunks",
        "cell_development_chunks",
        "cell_encirclement",
        "factions",
        "users",
        "faction_members",
        "faction_join_requests",
        "player_logs",
        "timelapse_frames",
        "timelapse_pending_captures",
        "timelapse_faction_names",
        "timelapse_faction_colors",
        "timelapse_diplomacy_snapshots",
        "timelapse_events",
        "timelapse_archives",
        "faction_history",
        "diplomacy_wars",
        "campaigns",
        "alliances",
        "user_notifications",
    ] {
        let has_rows: bool = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM {table})"))
            .fetch_one(pool)
            .await
            .map_err(|e| format!("初回起動検査（{table}）に失敗しました: {e}"))?;
        if has_rows {
            non_empty_tables.push(table);
        }
    }
    if !non_empty_tables.is_empty() {
        return Err(format!(
            "last_active_season_id が欠損していますが稼働済みデータ ({}) が残存しているため起動を中断します（不完全な復元DBの可能性があります）",
            non_empty_tables.join(", ")
        ));
    }
    Ok(())
}

pub(super) fn parse_positive_i64(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok().filter(|&v| v > 0)
}

/// 0 以上の整数文字列をパースする
pub(super) fn parse_non_negative_i64(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok().filter(|&v| v >= 0)
}


/// 既存トランザクション内でサーバー起動エポックを進めて返す（盤面バージョン単調増加用）
async fn advance_server_boot_epoch_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
) -> Result<u64, String> {
    let current_opt: Option<String> =
        sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'server_boot_epoch'")
            .fetch_optional(&mut **tx)
            .await
            .map_err(|e| format!("server_boot_epoch 読み込みエラー: {}", e))?;
    let next_epoch = match current_opt {
        Some(raw) => {
            let parsed = raw
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|&v| v > 0)
                .ok_or_else(|| format!("server_boot_epoch の値が不正です ({:?})", raw))?;
            parsed.saturating_add(1).clamp(1, u32::MAX as u64)
        }
        None => 1,
    };
    let next_epoch_str = next_epoch.to_string();
    db::save_setting_in_tx(tx, "server_boot_epoch", &next_epoch_str)
        .await
        .map_err(|e| format!("server_boot_epoch 保存エラー: {}", e))?;
    Ok(next_epoch)
}

/// サーバー起動ごとにインクリメントされる起動エポックを DB 上で進めて返す（盤面バージョン単調増加用）
pub(super) async fn advance_server_boot_epoch(pool: &sqlx::SqlitePool) -> Result<u64, String> {
    let mut tx = db::begin_immediate(pool)
        .await
        .map_err(|e| format!("server_boot_epoch 更新TX開始エラー: {}", e))?;
    let next_epoch = advance_server_boot_epoch_in_tx(&mut tx).await?;
    tx.commit()
        .await
        .map_err(|e| format!("server_boot_epoch 更新TXコミットエラー: {}", e))?;
    Ok(next_epoch)
}

/// 自動 DB バックアップの初回基準時刻照合の結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InitialAutoBackupState {
    /// 確定済みの基準時刻を取得した（`externally_confirmed_unix` は外部保存先で実際に確定確認した時刻のみ）
    Confirmed {
        last_backup_unix: i64,
        externally_confirmed_unix: Option<i64>,
    },
    /// 外部保存先に未確定コピーが残っている（外部確定履歴と永続未確定件数を引き継ぐ）
    UnconfirmedPending {
        last_confirmed_unix: i64,
        unconfirmed_count: u32,
    },
    /// ロック競合・タイムアウト・読込失敗・更新時刻不明等で外部照合不能（裏づけのない DB 時刻で先送りや抑止解除をせず短期再照合する）
    DeferredReconcile,
    /// シャットダウン要求により初期照合を中断した
    Shutdown,
}

/// 停止通知・ロック期限付きで自動 DB バックアップの初回基準時刻（UNIX秒）を照合する。
/// 記録なし・未確定・確認不能を区別し、確認不能時は現在時刻を初回基準として保存しない。
pub(super) async fn resolve_initial_last_auto_backup_state(
    pool: &sqlx::SqlitePool,
    backup_dir: &std::path::Path,
    db_path: &std::path::Path,
    explicit_deploy_id: Option<&str>,
    lock_timeout: std::time::Duration,
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
    now_unix: i64,
) -> InitialAutoBackupState {
    if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
        return InitialAutoBackupState::Shutdown;
    }
    let mut db_read_failed = false;
    let db_ts = match db::load_setting_strict(pool, "last_auto_backup_unix").await {
        Ok(Some(v)) => match parse_positive_i64(&v) {
            Some(ts) => Some(ts),
            None => {
                warn!("last_auto_backup_unix の値が不正です ({:?})。バックアップ一覧から再評価します", v);
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            warn!("last_auto_backup_unix の読み込みに失敗しました: {}", e);
            db_read_failed = true;
            None
        }
    };

    let mut owner_read_failed = false;
    let owner_id = match db::load_backup_owner_id(pool).await {
        Ok(id) => id,
        Err(e) => {
            warn!("backup_owner_id の読み込みに失敗しました: {}", e);
            owner_read_failed = true;
            None
        }
    };

    let resolution = match owner_id {
        Some(owner_id) => {
            let dir_for_list = backup_dir.to_path_buf();
            let db_for_list = db_path.to_path_buf();
            let deploy_for_list = explicit_deploy_id.map(str::to_string);
            let shutdown_for_list = shutdown_rx.cloned();
            match tokio::task::spawn_blocking(move || {
                db::resolve_confirmed_backup_timestamp_for_owner_with_shutdown(
                    &dir_for_list,
                    &db_for_list,
                    &owner_id,
                    deploy_for_list.as_deref(),
                    lock_timeout,
                    shutdown_for_list.as_ref(),
                )
            })
            .await
            {
                Ok(res) => res,
                Err(e) => db::BackupTimestampResolution::Unavailable {
                    reason: format!("確定済みバックアップ時刻確認タスク失敗: {e}"),
                    interrupted: false,
                },
            }
        }
        None if owner_read_failed => db::BackupTimestampResolution::Unavailable {
            reason: "backup_owner_id の読み込みに失敗しました".to_string(),
            interrupted: false,
        },
        None => db::BackupTimestampResolution::Confirmed {
            latest_confirmed_unix: None,
        },
    };

    match resolution {
        db::BackupTimestampResolution::Unavailable {
            reason,
            interrupted,
        } => {
            if interrupted || shutdown_rx.is_some_and(|rx| *rx.borrow()) {
                return InitialAutoBackupState::Shutdown;
            }
            // 外部照合不能時は裏づけのない DB 時刻で通常周期へ先送りしたり抑止を誤解除したりせず短期再照合へ回す
            warn!("自動バックアップ基準時刻の確認を一時保留します: {}", reason);
            InitialAutoBackupState::DeferredReconcile
        }
        db::BackupTimestampResolution::UnconfirmedPending {
            last_confirmed_unix,
            unconfirmed_count,
        } => {
            // pending 時は外部の確定済み履歴と永続未確定件数だけを引き継ぎ、
            // 旧版が未確定コピーに対して保存した裏づけのない DB 時刻で再作成を遅らせない
            let confirmed = last_confirmed_unix
                .map(|ts| ts.min(now_unix))
                .unwrap_or(0);
            InitialAutoBackupState::UnconfirmedPending {
                last_confirmed_unix: confirmed,
                unconfirmed_count,
            }
        }
        db::BackupTimestampResolution::Confirmed {
            latest_confirmed_unix,
        } => match (db_ts, latest_confirmed_unix) {
            (Some(a), Some(b)) => InitialAutoBackupState::Confirmed {
                last_backup_unix: a.max(b).min(now_unix),
                externally_confirmed_unix: Some(b.min(now_unix)),
            },
            (None, Some(b)) => InitialAutoBackupState::Confirmed {
                last_backup_unix: b.min(now_unix),
                externally_confirmed_unix: Some(b.min(now_unix)),
            },
            (Some(a), None) => InitialAutoBackupState::Confirmed {
                last_backup_unix: a.min(now_unix),
                externally_confirmed_unix: None,
            },
            (None, None) => {
                if db_read_failed || owner_read_failed {
                    return InitialAutoBackupState::DeferredReconcile;
                }
                if shutdown_rx.is_some_and(|rx| *rx.borrow()) {
                    return InitialAutoBackupState::Shutdown;
                }
                if let Err(e) =
                    db::save_setting(pool, "last_auto_backup_unix", &now_unix.to_string()).await
                {
                    warn!("last_auto_backup_unix の初回保存に失敗しました: {}", e);
                }
                InitialAutoBackupState::Confirmed {
                    last_backup_unix: now_unix,
                    externally_confirmed_unix: None,
                }
            }
        },
    }
}

/// テスト互換ラッパー: 自動 DB バックアップの初回基準時刻（UNIX秒）を復元・初期化する
#[cfg(test)]
pub(super) async fn resolve_initial_last_auto_backup_unix(
    pool: &sqlx::SqlitePool,
    backup_dir: &std::path::Path,
    db_path: &std::path::Path,
    explicit_deploy_id: Option<&str>,
    now_unix: i64,
) -> i64 {
    match resolve_initial_last_auto_backup_state(
        pool,
        backup_dir,
        db_path,
        explicit_deploy_id,
        std::time::Duration::from_secs(5),
        None,
        now_unix,
    )
    .await
    {
        InitialAutoBackupState::Confirmed {
            last_backup_unix, ..
        } => last_backup_unix,
        InitialAutoBackupState::UnconfirmedPending {
            last_confirmed_unix,
            ..
        } => last_confirmed_unix,
        InitialAutoBackupState::DeferredReconcile | InitialAutoBackupState::Shutdown => 0,
    }
}

/// 既存シーズン起動時に保存済み `endgame_boost_active` と現在時刻から算出した実終盤ブースト状態を整合させる
pub(super) async fn reconcile_startup_endgame_boost(
    state: &AppState,
    saved_endgame_boost: Option<bool>,
    now: chrono::DateTime<Utc>,
) -> Result<bool, String> {
    let actual_endgame_boost = state.is_endgame_ap_boost_active_at(now);
    let ap_cfg = state.current_ap_config();
    let season_id = state.current_season_id();

    match saved_endgame_boost {
        Some(false) if actual_endgame_boost => {
            let mut tx = db::begin_immediate(&state.pool)
                .await
                .map_err(|e| format!("endgame_boost_active 昇格TX開始エラー: {}", e))?;
            db::save_setting_in_tx(&mut tx, "endgame_boost_active", "1")
                .await
                .map_err(|e| format!("endgame_boost_active の正規化保存エラー: {}", e))?;
            db::insert_player_log(
                &mut *tx,
                db::PlayerLogInput::new(season_id, 0, "システム", 0, "system", &ap_cfg.endgame_boost_log_summary()),
            )
            .await
            .map_err(|e| format!("起動時終盤ブーストログ記録エラー: {}", e))?;
            tx.commit()
                .await
                .map_err(|e| format!("endgame_boost_active 昇格TXコミットエラー: {}", e))?;
            state.endgame_boost_active.store(true, Ordering::Release);
            Ok(true)
        }
        Some(true) if !actual_endgame_boost => {
            let mut tx = db::begin_immediate(&state.pool)
                .await
                .map_err(|e| format!("endgame_boost_active 解除TX開始エラー: {}", e))?;
            db::save_setting_in_tx(&mut tx, "endgame_boost_active", "0")
                .await
                .map_err(|e| format!("endgame_boost_active の正規化保存エラー: {}", e))?;
            tx.commit()
                .await
                .map_err(|e| format!("endgame_boost_active 解除TXコミットエラー: {}", e))?;
            state.endgame_boost_active.store(false, Ordering::Release);
            Ok(false)
        }
        Some(v) => {
            state.endgame_boost_active.store(v, Ordering::Release);
            Ok(v)
        }
        None => {
            state
                .endgame_boost_active
                .store(actual_endgame_boost, Ordering::Release);
            Ok(actual_endgame_boost)
        }
    }
}

/// 既存シーズン起動時に停止中跨ぎのフェーズ遷移を検出し、欠落した移行ログを補完する
pub(super) async fn reconcile_startup_phase_transition(
    state: &AppState,
    saved_synced_phase: Option<(i64, SeasonPhase)>,
    init_last_tick_minute: Option<i64>,
    init_last_tick_hour: Option<(i64, u32)>,
    now: chrono::DateTime<Utc>,
) -> Result<bool, String> {
    let season_id = state.current_season_id();
    let current_phase = state.phase_at(now);
    let rules = state.current_game_rules();
    let schedule = SeasonSchedule::from_rules(rules);

    match saved_synced_phase {
        Some((saved_sid, saved_phase)) if saved_sid == season_id && saved_phase != current_phase => {
            // 未実行の終了境界 (Active -> Frozen) は task2 の境界ティックが凍結ログを記録するため二重記録を避ける
            let is_auto_schedule = state.phase_override.read().is_none()
                && state.auto_frozen_season_id.load(Ordering::Acquire) != season_id;
            let offset = *state.manual_tick_offset.read();
            let cur_cycle_id = state.current_cycle_id();
            if current_phase == SeasonPhase::Frozen
                && is_auto_schedule
                && !state.has_earlier_custom_limit_before_natural_end(
                    rules,
                    None,
                    offset,
                    cur_cycle_id,
                )
            {
                if let Some(b_dt) = season::current_season_end_boundary_for_cycle(
                    now,
                    cur_cycle_id,
                    schedule,
                ) {
                    let b_mk = b_dt.timestamp() / 60;
                    let boundary_tick_pending = if rules.tick_interval_minutes == 60 {
                        let b_bucket = b_dt.timestamp() / 3600;
                        init_last_tick_minute.is_none_or(|m| m < b_mk)
                            && init_last_tick_hour.is_none_or(|(b, _)| b < b_bucket)
                    } else {
                        init_last_tick_minute.is_none_or(|m| m < b_mk)
                    };
                    if boundary_tick_pending {
                        return Ok(false);
                    }
                }
            }

            let phase_label = match current_phase {
                SeasonPhase::Preparation => "準備",
                SeasonPhase::Active => "開催",
                SeasonPhase::Frozen => "凍結（結果発表）",
            };
            let mut tx = db::begin_immediate(&state.pool)
                .await
                .map_err(|e| format!("起動時フェーズ移行ログ補完TX開始エラー: {}", e))?;
            db::insert_player_log(
                &mut *tx,
                db::PlayerLogInput::new(season_id, 0, "システム", 0, "system", &format!("フェーズ移行 → {}", phase_label)),
            )
            .await
            .map_err(|e| format!("起動時フェーズ移行ログ記録エラー: {}", e))?;
            let synced_val = season::format_synced_phase_setting(season_id, current_phase);
            db::save_setting_in_tx(&mut tx, "last_synced_phase", &synced_val)
                .await
                .map_err(|e| format!("起動時 last_synced_phase 更新エラー: {}", e))?;
            tx.commit()
                .await
                .map_err(|e| format!("起動時フェーズ移行ログ補完TXコミットエラー: {}", e))?;
            state.record_synced_phase(season_id, current_phase);
            Ok(true)
        }
        Some((saved_sid, saved_phase)) if saved_sid == season_id && saved_phase == current_phase => {
            state.record_synced_phase(season_id, current_phase);
            Ok(false)
        }
        _ => {
            let synced_val = season::format_synced_phase_setting(season_id, current_phase);
            db::save_setting(&state.pool, "last_synced_phase", &synced_val)
                .await
                .map_err(|e| format!("last_synced_phase の初期保存エラー: {}", e))?;
            state.record_synced_phase(season_id, current_phase);
            Ok(false)
        }
    }
}

/// 起動時のシーズン・サイクル解決結果
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StartupSeasonResolution {
    pub(super) season_id: i64,
    pub(super) season_cycle_id: i64,
    pub(super) is_resumed_existing_season: bool,
    pub(super) rollover_deferred: bool,
}

/// DB 記録値と現在時刻のサイクルIDから起動時のシーズンID・サイクルID・継続状態を決定する
pub(super) fn resolve_startup_season(
    recorded_season_id: Option<i64>,
    recorded_cycle_id: Option<i64>,
    wall_cycle_id: i64,
    phase_override: Option<SeasonPhase>,
) -> Result<StartupSeasonResolution, String> {
    if let Some(prev_cycle) = recorded_cycle_id {
        if prev_cycle > wall_cycle_id {
            return Err(format!(
                "記録済みサイクルID ({}) が現在の算出サイクルID ({}) より新しいため起動を中断します（システム時刻の巻き戻りの可能性があります）",
                prev_cycle, wall_cycle_id
            ));
        }
    }

    match recorded_season_id {
        None => {
            if let Some(prev_cycle) = recorded_cycle_id {
                return Err(format!(
                    "last_active_season_id が未設定ですが last_active_cycle_id ({}) が記録されているため、既存DBの欠損とみなして起動を中止しました。バックアップからDBを復元してください",
                    prev_cycle
                ));
            }
            Ok(StartupSeasonResolution {
                season_id: 1,
                season_cycle_id: wall_cycle_id,
                is_resumed_existing_season: false,
                rollover_deferred: false,
            })
        }
        Some(prev_sid) => {
            let prev_cycle = recorded_cycle_id.ok_or("last_active_cycle_id が未設定です")?;
            let required_cycle = prev_cycle + 1;
            if wall_cycle_id >= required_cycle {
                // 手動フェーズ固定中は max_ticks 自動凍結済みであっても結果発表を維持し、ロールオーバーを保留する
                if phase_override.is_some() {
                    Ok(StartupSeasonResolution {
                        season_id: prev_sid,
                        season_cycle_id: prev_cycle,
                        is_resumed_existing_season: true,
                        rollover_deferred: true,
                    })
                } else {
                    Ok(StartupSeasonResolution {
                        season_id: prev_sid.saturating_add(1 + (wall_cycle_id - required_cycle)),
                        season_cycle_id: wall_cycle_id,
                        is_resumed_existing_season: false,
                        rollover_deferred: false,
                    })
                }
            } else {
                Ok(StartupSeasonResolution {
                    season_id: prev_sid,
                    season_cycle_id: prev_cycle,
                    is_resumed_existing_season: true,
                    rollover_deferred: false,
                })
            }
        }
    }
}

const ADMIN_AUTH_FINGERPRINT_KEY: &str = "admin_auth_fingerprint";

/// 初回シーズン確定前の起動メタデータ（game_rules / 管理者認証指紋 / boot_epoch / VAPID鍵）以外の恒久データが存在するか判定する
pub(super) async fn has_persistent_db_data(pool: &sqlx::SqlitePool) -> Result<bool, String> {
    let has_data: bool = sqlx::query_scalar(
        "SELECT
            EXISTS(SELECT 1 FROM season_map_meta)
            OR EXISTS(SELECT 1 FROM chunks)
            OR EXISTS(SELECT 1 FROM cell_painter_chunks)
            OR EXISTS(SELECT 1 FROM cell_development_chunks)
            OR EXISTS(SELECT 1 FROM cell_encirclement)
            OR EXISTS(SELECT 1 FROM users)
            OR EXISTS(SELECT 1 FROM sessions)
            OR EXISTS(SELECT 1 FROM admin_sessions)
            OR EXISTS(SELECT 1 FROM factions)
            OR EXISTS(SELECT 1 FROM faction_members)
            OR EXISTS(SELECT 1 FROM faction_join_requests)
            OR EXISTS(SELECT 1 FROM faction_create_cooldowns)
            OR EXISTS(SELECT 1 FROM faction_join_request_cooldowns)
            OR EXISTS(SELECT 1 FROM faction_history)
            OR EXISTS(SELECT 1 FROM player_logs)
            OR EXISTS(SELECT 1 FROM timelapse_frames)
            OR EXISTS(SELECT 1 FROM timelapse_pending_captures)
            OR EXISTS(SELECT 1 FROM timelapse_faction_names)
            OR EXISTS(SELECT 1 FROM timelapse_faction_colors)
            OR EXISTS(SELECT 1 FROM timelapse_diplomacy_snapshots)
            OR EXISTS(SELECT 1 FROM timelapse_events)
            OR EXISTS(SELECT 1 FROM timelapse_archives)
            OR EXISTS(SELECT 1 FROM diplomacy_wars)
            OR EXISTS(SELECT 1 FROM ceasefire_proposals)
            OR EXISTS(SELECT 1 FROM ceasefire_schedules)
            OR EXISTS(SELECT 1 FROM ceasefire_cooldowns)
            OR EXISTS(SELECT 1 FROM diplomacy_truces)
            OR EXISTS(SELECT 1 FROM cession_proposals)
            OR EXISTS(SELECT 1 FROM point_transfer_proposals)
            OR EXISTS(SELECT 1 FROM push_subscriptions)
            OR EXISTS(SELECT 1 FROM user_notifications)
            OR EXISTS(SELECT 1 FROM alliances)
            OR EXISTS(SELECT 1 FROM alliance_members)
            OR EXISTS(SELECT 1 FROM alliance_invites)
            OR EXISTS(SELECT 1 FROM alliance_requests)
            OR EXISTS(SELECT 1 FROM alliance_cooldowns)
            OR EXISTS(SELECT 1 FROM protectorates)
            OR EXISTS(SELECT 1 FROM protectorate_proposals)
            OR EXISTS(SELECT 1 FROM protectorate_cooldowns)
            OR EXISTS(SELECT 1 FROM campaigns)
            OR EXISTS(SELECT 1 FROM war_members)
            OR EXISTS(SELECT 1 FROM war_wait)
            OR EXISTS(SELECT 1 FROM war_offers)
            OR EXISTS(SELECT 1 FROM account_access_stats)
            OR EXISTS(SELECT 1 FROM membership_clock WHERE ticks > 0)
            OR EXISTS(
                SELECT 1 FROM game_settings
                WHERE key NOT IN (
                    'game_rules',
                    'point_settlement_elapsed_ticks',
                    'admin_auth_fingerprint',
                    'server_boot_epoch',
                    'vapid_public_key',
                    'vapid_private_key'
                )
            )",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| format!("既存DBデータの確認に失敗しました: {}", e))?;
    Ok(has_data)
}

/// 起動時の管理者認証情報（dev_mode / admin_id / admin_password）を照合し、変更または無効化があれば既存 admin_sessions を全失効する
pub(crate) async fn reconcile_admin_sessions_on_startup(
    pool: &sqlx::SqlitePool,
    config: &Config,
) -> Result<(), String> {
    let Some(material) = config.admin_credentials_fingerprint_material() else {
        let deleted = sqlx::query("DELETE FROM admin_sessions")
            .execute(pool)
            .await
            .map_err(|e| format!("管理者セッション失効処理に失敗しました: {}", e))?
            .rows_affected();
        let _ = sqlx::query("DELETE FROM game_settings WHERE key = ?")
            .bind(ADMIN_AUTH_FINGERPRINT_KEY)
            .execute(pool)
            .await
            .map_err(|e| format!("管理者認証フィンガープリント削除に失敗しました: {}", e))?;
        if deleted > 0 {
            info!(
                "管理者ログインが無効化されているため既存管理者セッション {} 件を失効しました",
                deleted
            );
        }
        return Ok(());
    };

    let stored_fp = db::load_setting_strict(pool, ADMIN_AUTH_FINGERPRINT_KEY)
        .await
        .map_err(|e| format!("管理者認証フィンガープリント取得に失敗しました: {}", e))?;
    let matched = if let Some(stored) = stored_fp {
        let mat_for_verify = material.clone();
        tokio::task::spawn_blocking(move || crate::auth::verify_password(&mat_for_verify, &stored))
            .await
            .map_err(|e| format!("管理者認証フィンガープリント検証タスクが失敗しました: {}", e))?
    } else {
        false
    };

    if matched {
        return Ok(());
    }

    let new_fp = tokio::task::spawn_blocking(move || crate::auth::hash_password(&material))
        .await
        .map_err(|e| format!("管理者認証フィンガープリント生成タスクが失敗しました: {}", e))?
        .map_err(|e| format!("管理者認証フィンガープリント生成に失敗しました: {}", e))?;

    let mut tx = db::begin_immediate(pool)
        .await
        .map_err(|e| format!("管理者セッション更新トランザクション開始に失敗しました: {}", e))?;
    let deleted = sqlx::query("DELETE FROM admin_sessions")
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("管理者セッション全削除に失敗しました: {}", e))?
        .rows_affected();
    db::save_setting_in_tx(&mut tx, ADMIN_AUTH_FINGERPRINT_KEY, &new_fp)
        .await
        .map_err(|e| format!("管理者認証フィンガープリント保存に失敗しました: {}", e))?;
    tx.commit()
        .await
        .map_err(|e| format!("管理者セッション更新トランザクションコミットに失敗しました: {}", e))?;
    if deleted > 0 {
        info!(
            "管理者認証情報の変更を検知したため既存管理者セッション {} 件を失効しました",
            deleted
        );
    }
    Ok(())
}


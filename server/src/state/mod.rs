#[cfg(test)]
use crate::db::persist_board_in_tx;
use crate::auth::{hash_password, AdaptiveRateLimiter, LoginLockout, RateLimiter};
use crate::board::{
    effective_auto_paint_reinforce_limit, ActionMode, AutoPaintMode, AutoPaintStrategy,
    AutoPaintTargets, Board, CostConfig, GameRulesConfig, CHUNK_SIZE, MAX_AUTO_PAINT_CELLS,
    MAX_AUTO_PAINT_TOTAL_CELLS,
};
use crate::config::Config;
use crate::db::{
    begin_immediate, build_new_board_in_memory,
    finalize_season_rollover_in_tx, increment_war_captures_in_tx, insert_player_log,
    load_existing_board_only, load_setting_strict, now_rfc3339, persist_board_chunks_in_tx,
    reset_season_entities_in_tx, save_chunks_in_tx, save_setting_in_tx, serialize_highlight_cells,
    war_pair, PlayerLogInput, LOG_VISIBILITY_FACTION, LOG_VISIBILITY_PUBLIC,
    MAX_LOG_HIGHLIGHT_CELLS,
};
use crate::map_gen::{derive_season_seed, MapGenParams};
use crate::protocol::{encode_cell_diff_batch, encode_event_json, encode_tick_sync, AP_UNCHANGED};
use crate::season::{
    compute_cycle_id, compute_phase_jst_for_cycle, compute_tick_number_for_cycle,
    current_season_end_boundary_for_cycle, cycle_start_utc,
    format_synced_phase_setting, is_cycle_start_minute,
    is_season_end_boundary_minute_for_cycle,
    next_scheduled_tick, SeasonPhase, SeasonSchedule, SCHEDULE_CATCHUP_GRACE_MINUTES,
};
use axum::body::Bytes;
use chrono::{Timelike, Utc};
use dashmap::{DashMap, DashSet};
use parking_lot::{Mutex, RwLock};
use rand::seq::SliceRandom;
use rand::Rng;
use sqlx::{Row, SqlitePool};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, mpsc, watch, Notify};

mod auto_paint;
mod cache;
use cache::LiveBoard;
mod client_meta;
mod notifications;
pub use notifications::{CoreAttackBatchNotifyReservation, CoreAttackDbNotifyReservation};
mod schedule;
mod session;
pub(crate) mod tick_exec;
mod types;
mod access_stats;
mod ws_delivery;

pub use schedule::RegenerateMapError;
#[cfg(test)]
pub(crate) use tick_exec::compute_timelapse_content_hash;
pub(crate) use tick_exec::{
    compress_initial_timelapse_frame,
    insert_initial_timelapse_frame_in_tx, is_strong_timelapse_content_hash,
    TimelapseAllianceSnapshot,
};
pub use types::*;

use auto_paint::*;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) async fn remove_test_db(path: &std::path::Path) {
    // Windows ではプールを閉じた直後も SQLite ワーカーがファイルを保持する場合がある。
    for attempt in 0..=50 {
        match std::fs::remove_file(path) {
            Ok(()) => return,
            Err(e) if e.raw_os_error() == Some(32) && attempt < 50 => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Err(e) => panic!("テストDB削除失敗: {e}"),
        }
    }
}

/// 先読み中に他の操作が割り込んだかを判定する。処理中の読み取りは再利用しない。
#[derive(Default)]
pub struct ActionMutex {
    #[cfg(test)]
    lock_attempted: Notify,
    inner: tokio::sync::Mutex<()>,
    generation: AtomicU64,
}

impl ActionMutex {
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        #[cfg(test)]
        self.lock_attempted.notify_waiters();
        let guard = self.inner.lock().await;
        self.generation.fetch_add(1, Ordering::Relaxed);
        guard
    }

    /// 実行時間に依存せず、ロック保持中に同じロックを取得しようとした時点で失敗する。
    #[cfg(test)]
    pub async fn assert_no_lock<F: std::future::Future>(&self, task: F) -> F::Output {
        let _guard = self.lock().await;
        tokio::select! {
            biased;
            _ = self.lock_attempted.notified() => panic!("action_mutex の取得を検出"),
            result = task => result,
        }
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_lock_attempt(&self) {
        self.lock_attempted.notified().await;
    }

    pub fn idle_generation(&self) -> Option<u64> {
        let _guard = self.inner.try_lock().ok()?;
        Some(self.generation.load(Ordering::Relaxed))
    }

    pub fn acquired_next(&self, generation: u64) -> bool {
        self.generation.load(Ordering::Relaxed) == generation.wrapping_add(1)
    }
}

/// サーバー全体で共有されるアプリケーション状態
/// WebSocket 接続時に記録した未フラッシュのクライアント接続情報（IP・UA それぞれの更新番号付き）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingClientMeta {
    pub season_id: i64,
    pub map_generation: u64,
    pub ip: Option<String>,
    pub ip_seq: u64,
    pub user_agent: Option<String>,
    pub ua_seq: u64,
}

#[cfg(test)]
pub(crate) struct BackupRotateTestHook {
    pub entered_lock: Arc<tokio::sync::Notify>,
    pub release: Arc<tokio::sync::Notify>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AutoPaintVersionTracker {
    pub version: u64,
    pub enabled: u64,
    pub pct: u64,
    pub ap_mode: u64,
    pub reserve_ap: u64,
    pub mode: u64,
    pub target_layers: u64,
    pub targets: u64,
    pub strategy: u64,
    pub strategy_faction_id: u64,
    /// 脱退・追放・解散・併合・分離独立等の所属リセットを経た場合は true。
    /// 版未指定（旧クライアント）の保存による古い設定復活を 409 で防ぐ。
    pub membership_reset: bool,
}

#[derive(Debug, Clone)]
pub struct PendingRecolorLog {
    pub chunk_id: usize,
    pub season_id: i64,
    pub map_generation: u64,
    pub user_id: i64,
    pub username: String,
    pub faction_id: i64,
    pub summary: String,
}

/// 盤面フラッシュと同一TXで保存する保留再着色ログの上限件数
pub const MAX_PENDING_RECOLOR_LOGS: usize = 4096;

pub struct AppState {
    pub config: Config,
    pub pool: SqlitePool,
    pub board: Arc<LiveBoard>,
    pub map_params: RwLock<MapGenParams>,
    pub ap_config: RwLock<ApConfig>,
    pub cost_config: RwLock<CostConfig>,
    pub game_rules: RwLock<GameRulesConfig>,
    pub game_title: RwLock<String>,
    pub point_unit: RwLock<String>,
    pub faction_name_max_len: AtomicUsize,
    pub season_id: Arc<AtomicI64>,
    /// DB 障害中に再試行を続ける終了済み区間の同時保持数を制限する。
    pub batch_log_retry_slots: Arc<tokio::sync::Semaphore>,
    pub season_cycle_id: AtomicI64,
    pub auto_frozen_season_id: AtomicI64,
    /// 準備・凍結中に復元した盤面に限る。開催への復帰をコミットしてから消費する。
    pub pending_alliance_sync: RwLock<Option<(i64, u64)>>,
    pub endgame_boost_active: AtomicBool,
    pub phase_override: RwLock<Option<SeasonPhase>>,
    pub prep_auto_start_at: AtomicI64,
    pub map_regenerated_at: RwLock<Option<chrono::DateTime<Utc>>>,
    pub tick_catchup_min_minute: RwLock<Option<i64>>,
    pub manual_tick_offset: RwLock<u32>,
    /// 現在の勢力ポイント決算サイクルで経過したTick数（0..point_settlement_interval_ticks）
    pub point_settlement_elapsed_ticks: AtomicU16,
    /// DB に永続化済みの最終同期フェーズ `(season_id, phase)`（移行ログの重複・欠落防止用）
    /// 本番同時配信時の `index.html` 読み込み可否（`/readyz` 判定用）
    pub static_index_ready: AtomicBool,
    pub last_synced_phase: Mutex<Option<(i64, SeasonPhase)>>,
    /// WS へ通知済みの最終フェーズ `(season_id, phase)`（永続化再試行とは独立して管理）
    pub last_broadcast_phase: Mutex<Option<(i64, SeasonPhase)>>,
    /// 管理者操作や自動開幕で確定した最新フェーズ遷移 (世代番号, (season_id, phase, is_auto_schedule))
    pub committed_phase_transition: Mutex<(u64, Option<(i64, SeasonPhase, bool)>)>,
    pub broadcast_tx: broadcast::Sender<Bytes>,
    pub broadcast_diff_tx: broadcast::Sender<Bytes>,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutting_down: AtomicBool,
    pub bg_tasks_alive: AtomicBool,
    pub argon2_semaphore: Arc<tokio::sync::Semaphore>,
    pub admin_argon2_semaphore: Arc<tokio::sync::Semaphore>,
    pub timelapse_export_semaphore: Arc<tokio::sync::Semaphore>,
    pub timelapse_full_frame_sem: Arc<tokio::sync::Semaphore>,
    pub timelapse_full_verify_wait_sem: Arc<tokio::sync::Semaphore>,
    pub timelapse_full_verify_cache:
        Arc<parking_lot::Mutex<crate::timelapse::FullFrameVerifyCache>>,
    pub timelapse_full_verify_inflight:
        Arc<parking_lot::Mutex<crate::timelapse::FullFrameVerifyInflightMap>>,
    pub(crate) delta_preparing: parking_lot::Mutex<crate::timelapse::DeltaPreparations>,
    #[cfg(test)]
    pub(crate) prepare_gate: parking_lot::Mutex<Option<(Arc<tokio::sync::Semaphore>, Arc<tokio::sync::Notify>)>>,
    pub(crate) delta_flights: parking_lot::Mutex<crate::timelapse::DeltaFlights>,
    #[cfg(test)]
    pub(crate) detail_snapshots: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) delta_chain_reads: std::sync::atomic::AtomicUsize,
    pub(crate) delta_read_slots: Arc<tokio::sync::Semaphore>,
    #[cfg(test)]
    pub(crate) delta_gate: parking_lot::Mutex<Option<(i64, Arc<tokio::sync::Semaphore>, Arc<tokio::sync::Notify>)>>,
    pub timelapse_frame_sem: Arc<tokio::sync::Semaphore>,
    pub timelapse_export_active_ips: Arc<DashSet<String>>,
    pub admin_password_hash: Option<String>,
    pub ip_limiter: RateLimiter,
    pub account_limiter: RateLimiter,
    pub action_ip_limiter: RateLimiter,
    pub action_account_limiter: RateLimiter,
    pub register_limiter: RateLimiter,
    pub register_daily_limiter: RateLimiter,
    pub login_limiter: RateLimiter,
    pub login_account_limiter: RateLimiter,
    pub login_username_limiter: RateLimiter,
    pub admin_login_limiter: RateLimiter,
    pub admin_global_login_limiter: RateLimiter,
    pub admin_trusted_ips: RwLock<HashMap<String, Instant>>,
    pub read_limiter: RateLimiter,
    pub public_cell_diag_limiter: RateLimiter,
    pub timelapse_export_limiter: RateLimiter,
    pub log_search_limiter: RateLimiter,
    pub ws_handshake_limiter: RateLimiter,
    pub recolor_limiter: AdaptiveRateLimiter,
    pub recolor_global_limiter: RateLimiter,
    pub cession_send_limiter: RateLimiter,
    pub cession_eval_limiter: RateLimiter,
    pub alliance_mutation_limiter: RateLimiter,
    pub secede_attempt_limiter: RateLimiter,
    pub ops_limiter: RateLimiter,
    pub metrics_admin_auth_limiter: RateLimiter,
    pub admin_lockout: LoginLockout,
    pub faction_color_cooldown: DashMap<i64, Instant>,
    pub faction_rename_cooldown: DashMap<i64, Instant>,
    pub ceasefire_reject_cooldown: DashMap<(i64, i64), Instant>,
    pub ceasefire_accept_cooldown: DashMap<(i64, i64), Instant>,
    pub ceasefire_cancel_cooldown: DashMap<(i64, i64), Instant>,
    pub campaign_ceasefire_reject_cooldown: DashMap<(i64, i64, i64), Instant>,
    pub campaign_ceasefire_cancel_cooldown: DashMap<(i64, i64, i64), Instant>,
    pub cession_reject_cooldown: DashMap<(i64, i64, bool), Instant>,
    pub cession_accept_cooldown: DashMap<(i64, i64), Instant>,
    pub cession_cancel_cooldown: DashMap<(i64, i64, bool), Instant>,
    pub faction_settings_cooldown: DashMap<i64, Instant>,
    pub faction_perm_cooldown: DashMap<(i64, i64), Instant>,
    pub faction_membership_notify_cooldown: DashMap<(i64, i64, bool), Instant>,
    pub core_attack_alert_cooldown: DashMap<(u16, u16), Instant>,
    pub core_attack_db_notify_cooldown: DashMap<(u16, u16), Instant>,
    /// 配信と履歴保存を別々に行う処理の完了を、全件既読・削除の前に待つための受信側。
    pending_notification_saves: Mutex<Vec<watch::Receiver<()>>>,
    pub recolor_log_cooldown: DashMap<(i64, i64), Instant>,
    /// 定期・バックアップ前フラッシュで盤面チャンクと同一TX保存する再着色監査ログ
    pub pending_recolor_logs: parking_lot::Mutex<Vec<PendingRecolorLog>>,
    /// バッチ攻撃割引の端数切捨て分（0..=49 centi-AP）を短時間持ち越し、batch_id 切替連打による超過割引を防ぐ
    /// キー: (user_id, season_id, map_generation, faction_id)
    /// 値: (debt_x100, recorded_at, debt_generation)
    pub batch_discount_rounding_debt: DashMap<(i64, i64, u64, u16), (u64, Instant, u64)>,
    /// 残高スナップショット（debt_x100, ttl_ms, debt_version）の読み書きを直列化するロック
    pub batch_discount_debt_lock: parking_lot::RwLock<()>,
    /// 残高・期限の更新順序を識別するためのプロセス内単調増加版
    pub batch_discount_debt_seq: AtomicU64,
    /// 別タブ向け AP 同期通知の更新順序を識別するためのプロセス内単調増加版
    pub user_ap_sync_seq: AtomicU64,
    /// 全員向け AP 更新（Tick 補充・自動塗り・全体付与）の最新 `user_ap_sync_seq`
    pub global_ap_sync_seq: AtomicU64,
    /// 特定ユーザーの AP 更新が確定した最新 `user_ap_sync_seq`（初期AP読取時の別人更新誤検知を防ぐ）
    pub user_ap_sync_versions: DashMap<i64, u64>,
    /// 各 WS 接続で未終了のクライアントバッチ `(user_id, conn_id, batch_id)` の参照数（`/me` での接続別終了確定照合に使用）
    pub active_discount_batch_ids: DashMap<(i64, u64, u32), usize>,
    /// 割譲元ごとに、提案が0件と確認済みのシーズンだけを保持する。
    pub empty_cession_seasons: DashMap<u16, i64>,
    pub(crate) cession_hints: Mutex<HashMap<i64, crate::api::CessionHint>>,
    pub session_cache: DashMap<String, (i64, i64)>,
    pub admin_session_cache: DashMap<String, (String, i64)>,
    pub session_cache_epoch: AtomicU64,
    pub admin_session_cache_epoch: watch::Sender<u64>,
    pub session_cache_lock: RwLock<()>,
    pub action_mutex: ActionMutex,
    /// 盤面・日程・フェーズの切替と状態照会・認証TXの排他ロック（ペイント等の action_mutex とは分離）
    pub season_lifecycle_lock: Arc<tokio::sync::RwLock<()>>,
    /// 自動塗りタイムアウト時に次回ティックへ優先繰り越しするユーザーID一覧
    pub auto_paint_deferred_user_ids: Mutex<Vec<i64>>,
    /// dev_mode 限定のデバッグ Bot ランタイム状態（本番では未使用）
    pub debug_bot: parking_lot::Mutex<crate::debug_bot::profile::DebugBotRuntime>,
    /// Targeted 自動塗りの走査開始位置を毎ティック巡回させるためのラウンドカウンタ
    pub auto_paint_scan_round: AtomicU64,
    pub timelapse_write_lock: tokio::sync::Mutex<Option<LastTimelapseState>>,
    pub timelapse_capture_seq: AtomicU64,
    pub timelapse_manual_cooldown: Mutex<Option<Instant>>,
    /// 起動時の未確定タイムラプス復旧が一時失敗して未完了のままかどうか
    pub startup_timelapse_recovery_pending: AtomicBool,
    pub db_backup_lock: tokio::sync::Mutex<()>,
    pub db_backup_cooldown: Mutex<Option<Instant>>,
    /// 直近に作成成功したバックアップファイル名（世代整理の再試行時に未来日付の旧世代より優先して保護する）
    pub latest_backup_filename: Mutex<Option<String>>,
    /// テスト用: 手動バックアップ整理のロック取得到達と停止・再開を同期するフック
    #[cfg(test)]
    pub(crate) backup_rotate_test_hook: Mutex<Option<BackupRotateTestHook>>,
    /// テスト用: ランキング集計のキャッシュ格納判定直前に世代競合を注入するフック
    #[cfg(test)]
    pub(crate) player_rankings_before_store_hook: Mutex<Option<Box<dyn FnMut() + Send>>>,
    #[cfg(test)]
    pub(crate) abandon_plan_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    pub(crate) rankings_counted_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    refill_gates: [Mutex<Option<(Arc<Notify>, Arc<Notify>)>>; 2],
    #[cfg(test)]
    pub(crate) joint_evaluation_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    pub(crate) ceasefire_detail_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    pub(crate) tick_extinction_committed_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    pub(crate) annexation_committed_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    /// 滅亡の確定直後、配信前に処理を打ち切って再起動を検証する。
    #[cfg(test)]
    pub(crate) stop_after_extinction_commit: AtomicBool,
    #[cfg(test)]
    pub(crate) session_lookup_hook: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    #[cfg(test)]
    pub(crate) admin_auth_resolved_count: AtomicUsize,
    #[cfg(test)]
    pub(crate) admin_auth_resolved_notify: Notify,
    #[cfg(test)]
    pub(crate) admin_lock_wait_count: AtomicUsize,
    #[cfg(test)]
    pub(crate) admin_lock_wait_notify: Notify,
    #[cfg(test)]
    pub(crate) timelapse_save_retry_count: AtomicUsize,
    #[cfg(test)]
    pub(crate) timelapse_save_retry_notify: Notify,
    #[cfg(test)]
    pub(crate) timelapse_save_retry_errors: Mutex<Vec<String>>,
    pub map_generation: Arc<AtomicU64>,
    /// SQLite の entity_generation。盤面読み取りロック内で応答の内容と同時に取得する。
    pub persistent_board_generation: AtomicI64,
    pub tick_schedule_reset_gen: AtomicU64,
    pub snapshot_request_id: AtomicU64,
    // 圧縮中に旧版になった結果は撮影前の待機者だけに渡す。
    pub snapshot_refresh_lock: tokio::sync::Mutex<Option<(u64, i64, CachedSnapshot)>>,
    #[cfg(test)]
    pub snapshot_input_bytes: AtomicU64,
    pub snapshot_cache: parking_lot::RwLock<Option<CachedSnapshot>>,
    pub snapshot_cache_epoch: AtomicU64,
    pub snapshot_version: AtomicU64,
    pub dev_snapshot_refresh_lock: tokio::sync::Mutex<()>,
    pub dev_snapshot_cache: parking_lot::RwLock<Option<CachedSnapshot>>,
    pub dev_snapshot_cache_epoch: AtomicU64,
    pub dev_snapshot_version: AtomicU64,
    pub(crate) dev_recent: parking_lot::Mutex<VecDeque<(u64,u16,u16,u8)>>,
    pub preview_bulk_epoch: AtomicU64,
    preview_last_paint: DashMap<u16, u64>,
    #[cfg(test)]
    pub economy_reads: AtomicU64,
    #[cfg(test)]
    pub encirclement_copies: AtomicU64,
    // 勢力ごとに直近の確定版だけ保持し、認可結果や会員情報は共有しない。
    pub(crate) detail_economy: DashMap<u16, (
        crate::api::FactionReadVersion, GameRulesConfig, CostConfig,
        Arc<tokio::sync::OnceCell<crate::board::FactionEconomySnapshot>>,
    )>,
    pub factions_refresh_lock: tokio::sync::Mutex<()>,
    pub factions_cache: parking_lot::RwLock<Option<(i64, u64, Instant, Bytes)>>,
    pub factions_cache_epoch: AtomicU64,
    pub player_rankings_refresh_lock: tokio::sync::Mutex<()>,
    pub player_rankings_cache: parking_lot::RwLock<Option<(i64, Instant, Bytes)>>,
    pub player_rankings_cache_epoch: AtomicU64,
    /// DB確定前からメモリ盤面反映完了までランキング集計と競合する更新の進行中件数
    pub player_rankings_inflight_mutations: AtomicUsize,
    pub encirclement_refresh_lock: tokio::sync::Mutex<()>,
    pub encirclement_cache: parking_lot::RwLock<Option<(i64, u64, Instant, Bytes)>>,
    pub encirclement_cache_epoch: AtomicU64,
    pub online_users_refresh_lock: tokio::sync::Mutex<()>,
    pub online_users_cache: parking_lot::RwLock<Option<(i64, Instant, Bytes)>>,
    pub online_users_cache_epoch: AtomicU64,
    pub diplomacy_refresh_lock: tokio::sync::Mutex<()>,
    pub diplomacy_cache: parking_lot::RwLock<Option<Arc<CachedDiplomacyPublic>>>,
    pub diplomacy_cache_epoch: AtomicU64,
    pub timelapse_frames_refresh_lock: tokio::sync::Mutex<()>,
    pub timelapse_frames_epoch: AtomicU64,
    pub timelapse_season_epochs: parking_lot::Mutex<HashMap<i64, u64>>,
    pub timelapse_frames_cache:
        parking_lot::RwLock<std::collections::HashMap<i64, (Instant, Bytes)>>,
    /// 勢力別発進港海域キャッシュ（単セル塗り時の無関係勢力・包囲クラスタ奪取での全破棄を防ぐ）
    pub faction_port_seas_global_version: AtomicU64,
    pub faction_port_seas_versions: DashMap<u16, u64>,
    pub faction_port_seas_cache: DashMap<u16, (i64, u64, u64, u64, Arc<HashSet<(u16, u32)>>)>,
    /// 認証済み割譲・独立プレビュー向けの包囲診断同時実行数上限（1000×1000 盤面での read lock / blocking 枯渇防止）
    pub encirclement_diag_sem: Arc<tokio::sync::Semaphore>,
    /// 未認証公開マス情報 API (`GET /api/board/cell`) 専用の包囲診断同時実行数上限（認証済み API との枠奪い合い防止）
    pub public_cell_diag_sem: Arc<tokio::sync::Semaphore>,
    /// ログ部分一致検索 (LIKE '%...%') の同時実行数上限（SQLite 読み取りプール飽和防止）
    pub log_search_sem: Arc<tokio::sync::Semaphore>,
    /// Cloudflare Turnstile 検証用 HTTP クライアント
    pub turnstile_http_client: reqwest::Client,
    /// Cloudflare Turnstile Siteverify エンドポイント URL（テスト時差し替え可能）
    pub turnstile_verify_url: String,
    /// 接続上限にはハンドシェイク中の予約も含める。
    pub ws_total_slots: AtomicUsize,
    /// 接続枠の解放後も、耐久キューから履歴への確定が残る接続数。
    pub ws_finalizing: AtomicUsize,
    pub ws_anon_slots: AtomicUsize,
    pub ws_user_slots: DashMap<i64, usize>,
    pub online_count: AtomicUsize,
    pub anon_online_count: AtomicUsize,
    pub ws_ip_counts: DashMap<String, usize>,
    /// 盤面再生成を跨ぐ ID 再採番で新旧接続を混線させないよう `(map_generation, user_id)` で管理する
    pub ws_user_counts: DashMap<(u64, i64), usize>,
    /// 盤面公開と接続統計・切断記録の世代を揃える。非同期処理を跨いで保持しない。
    pub(crate) ws_presence_lock: parking_lot::RwLock<()>,
    #[cfg(test)]
    pub(crate) before_disconnect_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    access_stats: parking_lot::Mutex<access_stats::AccessStats>,
    #[cfg(test)]
    pub(crate) access_minute_override: AtomicI64,
    pub ws_user_senders: DashMap<i64, Vec<WsDirectSender>>,
    /// セッショントークンから該当 WS 接続群 (user_id, conn_id) を O(1) で特定する逆引きインデックス
    pub ws_token_index: DashMap<String, Vec<(i64, u64)>>,
    pub online_users_notify: Notify,
    /// 管理画面 SSE 向けオンライン中ユーザー ID 一覧（昇順）の配信チャネル
    pub online_users_watch: watch::Sender<Arc<Vec<i64>>>,
    /// 同接人数デバウンスブロードキャスターが初期スナップショットを反映済みか
    pub online_users_broadcaster_started: AtomicBool,
    #[cfg(test)]
    pub online_users_debounce_cycles: AtomicU64,
    #[cfg(test)]
    pub online_users_debounce_done: Notify,
    /// 管理画面 SSE の同時接続数カウンタ
    pub admin_stream_count: AtomicUsize,
    /// 最終タブ切断時に記録した未フラッシュの最終切断時刻 (user_id -> (season_id, map_generation, UNIX秒))
    pub pending_last_disconnected: DashMap<i64, (i64, u64, i64)>,
    /// WebSocket 接続時に記録した未フラッシュのクライアント情報
    pub pending_client_meta: DashMap<i64, PendingClientMeta>,
    /// 保留クライアント情報の IP・UA ごとの単調増加更新番号
    pub(crate) client_meta_seq: AtomicU64,
    /// `flush_pending_client_meta` とログイン時の最終接続情報更新の並列競合による旧値上書きを防ぐ排他ロック
    pub(crate) client_meta_flush_lock: tokio::sync::RwLock<()>,
    /// IP 逆引き結果の TTL キャッシュ (canonical_ip -> (hostname, 取得時刻))
    pub reverse_dns_cache: DashMap<String, (Option<String>, Instant)>,
    /// IP 逆引きの同時実行数制限セマフォ
    pub reverse_dns_sem: Arc<tokio::sync::Semaphore>,
    pub ws_broadcast_lag_count: AtomicU64,
    pub ws_broadcast_event_lag_count: AtomicU64,
    pub ws_direct_drop_count: AtomicU64,
    pub ws_direct_overflow_count: AtomicU64,
    pub vapid_keys: RwLock<Option<crate::push::VapidKeys>>,
    pub push_disabled: AtomicBool,
    pub push_tx: mpsc::Sender<crate::push::PushDispatchJob>,
    push_rx: Mutex<Option<mpsc::Receiver<crate::push::PushDispatchJob>>>,
    pub web_push_sent_count: Arc<AtomicU64>,
    pub web_push_failed_count: Arc<AtomicU64>,
    pub web_push_dropped_count: AtomicU64,
    ws_conn_seq: AtomicU64,
    /// 起動プロセスごとに一意な乱数（再起動やバックアップ復元を跨いだ一覧世代識別に使う）
    pub boot_nonce: u64,
    /// `dev_mode` 限定: Bot 代理ログインで発行したセッショントークンハッシュ -> user_id
    /// （通常の本人セッションや管理者の手動代理ログインは含めない）
    pub debug_bot_session_tokens: DashMap<String, i64>,
}

/// 既存トランザクション内で game_settings テーブルへ設定値を保存し、文脈付きエラー文字列を返す
async fn save_setting_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    save_setting_in_tx(tx, key, value)
        .await
        .map_err(|e| format!("設定({})の保存失敗: {}", key, e))
}

impl AppState {
    #[cfg(test)]
    async fn wait_refill_gate(&self, phase: usize) {
        let gate = self.refill_gates[phase].lock().take();
        if let Some((arrived, resume)) = gate {
            arrived.notify_one();
            resume.notified().await;
        }
    }

    #[cfg(test)]
    pub fn new(
        config: Config,
        pool: SqlitePool,
        board: Board,
        map_params: MapGenParams,
        season_id: i64,
    ) -> Self {
        Self::with_turnstile_client(
            config, pool, board, map_params, season_id,
            crate::turnstile::build_turnstile_http_client().unwrap(),
        )
    }

    pub fn with_turnstile_client(
        mut config: Config,
        pool: SqlitePool,
        board: Board,
        map_params: MapGenParams,
        season_id: i64,
        turnstile_http_client: reqwest::Client,
    ) -> Self {
        // 手動操作の書込TX中に全経過の索引を構築しない。
        board.cell_encirclement.by_owner();
        config.allowed_origins = crate::config::normalize_allowed_origins(config.allowed_origins);
        let (broadcast_tx, _) = broadcast::channel(2048);
        let (broadcast_diff_tx, _) = broadcast::channel(4096);
        let (shutdown_tx, _) = watch::channel(false);
        let (push_tx, push_rx) = mpsc::channel(crate::push::PUSH_QUEUE_CAPACITY);
        // 管理者パスワードは起動時に1回だけ Argon2id ハッシュ化し、Config 内の平文は即座に消去する
        let admin_password_hash = config.take_admin_password().map(|pw| {
            hash_password(&pw).expect("管理者パスワードのハッシュ化に失敗しました")
        });
        let daily_reg_limit = config.register_daily_limit_per_ip.max(1) as f64;
        board.sync_painted_user_ids_from_painters();
        let all_cids: Vec<usize> = (0..board.total_chunks).collect();
        board.mark_index_dirty_ids(&all_cids);
        // 初回の海上侵攻等で非同期ワーカー上に 100万マス BFS が走らないよう起動時に地形トポロジを構築する
        let _ = board.get_or_build_terrain_topology();
        Self {
            config,
            pool,
            board: Arc::new(LiveBoard::new(board)),
            map_params: RwLock::new(map_params),
            ap_config: RwLock::new(ApConfig::default()),
            cost_config: RwLock::new(CostConfig::default()),
            game_rules: RwLock::new(GameRulesConfig::default()),
            game_title: RwLock::new(DEFAULT_GAME_TITLE.to_string()),
            point_unit: RwLock::new(DEFAULT_POINT_UNIT.to_string()),
            faction_name_max_len: AtomicUsize::new(DEFAULT_FACTION_NAME_MAX_LEN),
            season_id: Arc::new(AtomicI64::new(season_id)),
            batch_log_retry_slots: Arc::new(tokio::sync::Semaphore::new(64)),
            season_cycle_id: AtomicI64::new(season_id),
            auto_frozen_season_id: AtomicI64::new(0),
            pending_alliance_sync: RwLock::new(None),
            endgame_boost_active: AtomicBool::new(false),
            phase_override: RwLock::new(None),
            prep_auto_start_at: AtomicI64::new(0),
            map_regenerated_at: RwLock::new(None),
            tick_catchup_min_minute: RwLock::new(None),
            manual_tick_offset: RwLock::new(0),
            point_settlement_elapsed_ticks: AtomicU16::new(0),
            static_index_ready: AtomicBool::new(true),
            last_synced_phase: Mutex::new(None),
            last_broadcast_phase: Mutex::new(None),
            committed_phase_transition: Mutex::new((0, None)),
            broadcast_tx,
            broadcast_diff_tx,
            shutdown_tx,
            shutting_down: AtomicBool::new(false),
            bg_tasks_alive: AtomicBool::new(true),
            argon2_semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_ARGON2)),
            admin_argon2_semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_ADMIN_ARGON2)),
            timelapse_export_semaphore: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_TIMELAPSE_EXPORTS,
            )),
            timelapse_full_frame_sem: Arc::new(tokio::sync::Semaphore::new(8)),
            timelapse_full_verify_wait_sem: Arc::new(tokio::sync::Semaphore::new(32)),
            timelapse_full_verify_cache: Arc::new(parking_lot::Mutex::new(
                crate::timelapse::FullFrameVerifyCache::default(),
            )),
            timelapse_full_verify_inflight: Arc::new(parking_lot::Mutex::new(
                std::collections::HashMap::new(),
            )),
            delta_preparing: Default::default(),
            #[cfg(test)]
            prepare_gate: Default::default(),
            delta_flights: Default::default(),
            #[cfg(test)]
            detail_snapshots: Default::default(),
            #[cfg(test)]
            delta_chain_reads: Default::default(),
            delta_read_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            #[cfg(test)]
            delta_gate: Default::default(),
            timelapse_frame_sem: Arc::new(tokio::sync::Semaphore::new(8)),
            timelapse_export_active_ips: Arc::new(DashSet::new()),
            admin_password_hash,
            ip_limiter: RateLimiter::new(10),
            account_limiter: RateLimiter::new(10),
            action_ip_limiter: RateLimiter::with_burst(
                crate::board::DEFAULT_PAINT_BURST as f64,
                crate::board::DEFAULT_PAINT_MAX_PER_SEC as f64,
            ),
            action_account_limiter: RateLimiter::with_burst(
                crate::board::DEFAULT_PAINT_BURST as f64,
                crate::board::DEFAULT_PAINT_MAX_PER_SEC as f64,
            ),
            register_limiter: RateLimiter::with_burst(3.0, 3.0 / 600.0),
            register_daily_limiter: RateLimiter::with_burst(
                daily_reg_limit,
                daily_reg_limit / 86_400.0,
            ),
            login_limiter: RateLimiter::with_burst(10.0, 10.0 / 60.0),
            login_account_limiter: RateLimiter::with_burst(10.0, 10.0 / 300.0),
            login_username_limiter: RateLimiter::with_burst(20.0, 20.0 / 300.0),
            admin_login_limiter: RateLimiter::with_burst(5.0, 5.0 / 300.0),
            admin_global_login_limiter: RateLimiter::with_burst(15.0, 15.0 / 300.0),
            admin_trusted_ips: RwLock::new(HashMap::new()),
            read_limiter: RateLimiter::with_burst(40.0, 20.0),
            public_cell_diag_limiter: RateLimiter::with_burst(6.0, 2.0),
            timelapse_export_limiter: RateLimiter::with_burst(3.0, 0.2),
            log_search_limiter: RateLimiter::with_burst(8.0, 2.0),
            ws_handshake_limiter: RateLimiter::with_burst(20.0, 5.0),
            recolor_limiter: AdaptiveRateLimiter::new(
                2.0,
                1.0,
                std::time::Duration::from_secs(300),
            ),
            recolor_global_limiter: RateLimiter::new(
                crate::board::DEFAULT_RECOLOR_GLOBAL_MAX_PER_SEC as u32,
            ),
            cession_send_limiter: RateLimiter::with_burst(5.0, 5.0 / 60.0),
            cession_eval_limiter: RateLimiter::with_burst(10.0, 10.0 / 60.0),
            alliance_mutation_limiter: RateLimiter::with_burst(5.0, 5.0 / 60.0),
            secede_attempt_limiter: RateLimiter::with_burst(6.0, 6.0 / 60.0),
            ops_limiter: RateLimiter::with_burst(30.0, 5.0),
            metrics_admin_auth_limiter: RateLimiter::with_burst(10.0, 10.0 / 60.0),
            admin_lockout: LoginLockout::new(5, std::time::Duration::from_secs(900)),
            faction_color_cooldown: DashMap::new(),
            faction_rename_cooldown: DashMap::new(),
            ceasefire_reject_cooldown: DashMap::new(),
            ceasefire_accept_cooldown: DashMap::new(),
            ceasefire_cancel_cooldown: DashMap::new(),
            campaign_ceasefire_reject_cooldown: DashMap::new(),
            campaign_ceasefire_cancel_cooldown: DashMap::new(),
            cession_reject_cooldown: DashMap::new(),
            cession_accept_cooldown: DashMap::new(),
            cession_cancel_cooldown: DashMap::new(),
            faction_settings_cooldown: DashMap::new(),
            faction_perm_cooldown: DashMap::new(),
            faction_membership_notify_cooldown: DashMap::new(),
            core_attack_alert_cooldown: DashMap::new(),
            core_attack_db_notify_cooldown: DashMap::new(),
            pending_notification_saves: Mutex::default(),
            recolor_log_cooldown: DashMap::new(),
            pending_recolor_logs: parking_lot::Mutex::new(Vec::new()),
            batch_discount_rounding_debt: DashMap::new(),
            batch_discount_debt_lock: parking_lot::RwLock::new(()),
            batch_discount_debt_seq: AtomicU64::new(0),
            user_ap_sync_seq: AtomicU64::new(0),
            global_ap_sync_seq: AtomicU64::new(0),
            user_ap_sync_versions: DashMap::new(),
            active_discount_batch_ids: DashMap::new(),
            empty_cession_seasons: DashMap::new(),
            cession_hints: Mutex::default(),
            session_cache: DashMap::new(),
            admin_session_cache: DashMap::new(),
            session_cache_epoch: AtomicU64::new(0),
            admin_session_cache_epoch: watch::channel(0).0,
            session_cache_lock: RwLock::new(()),
            action_mutex: ActionMutex::default(),
            season_lifecycle_lock: Arc::default(),
            auto_paint_deferred_user_ids: Mutex::new(Vec::new()),
            debug_bot: parking_lot::Mutex::new(crate::debug_bot::profile::DebugBotRuntime::default()),
            auto_paint_scan_round: AtomicU64::new(0),
            timelapse_write_lock: tokio::sync::Mutex::new(None),
            timelapse_capture_seq: AtomicU64::new(0),
            timelapse_manual_cooldown: Mutex::new(None),
            startup_timelapse_recovery_pending: AtomicBool::new(false),
            db_backup_lock: tokio::sync::Mutex::new(()),
            db_backup_cooldown: Mutex::new(None),
            latest_backup_filename: Mutex::new(None),
            #[cfg(test)]
            backup_rotate_test_hook: Mutex::new(None),
            #[cfg(test)]
            player_rankings_before_store_hook: Mutex::new(None),
            #[cfg(test)]
            abandon_plan_hook: Mutex::new(None),
            #[cfg(test)]
            rankings_counted_hook: Mutex::new(None),
            #[cfg(test)]
            refill_gates: Default::default(),
            #[cfg(test)]
            joint_evaluation_gate: Mutex::new(None),
            #[cfg(test)]
            ceasefire_detail_gate: Mutex::new(None),
            #[cfg(test)]
            tick_extinction_committed_hook: Mutex::new(None),
            #[cfg(test)]
            annexation_committed_hook: Mutex::new(None),
            #[cfg(test)]
            stop_after_extinction_commit: AtomicBool::new(false),
            #[cfg(test)]
            session_lookup_hook: Mutex::new(None),
            #[cfg(test)]
            admin_auth_resolved_count: AtomicUsize::new(0),
            #[cfg(test)]
            admin_auth_resolved_notify: Notify::new(),
            #[cfg(test)]
            admin_lock_wait_count: AtomicUsize::new(0),
            #[cfg(test)]
            admin_lock_wait_notify: Notify::new(),
            #[cfg(test)]
            timelapse_save_retry_count: AtomicUsize::new(0),
            #[cfg(test)]
            timelapse_save_retry_notify: Notify::new(),
            #[cfg(test)]
            timelapse_save_retry_errors: Mutex::new(Vec::new()),
            map_generation: Arc::default(),
            persistent_board_generation: AtomicI64::new(0),
            tick_schedule_reset_gen: AtomicU64::new(0),
            snapshot_request_id: AtomicU64::new(0),
            snapshot_refresh_lock: tokio::sync::Mutex::new(None),
            #[cfg(test)]
            snapshot_input_bytes: AtomicU64::new(0),
            snapshot_cache: parking_lot::RwLock::new(None),
            snapshot_cache_epoch: AtomicU64::new(0),
            snapshot_version: AtomicU64::new(0),
            dev_snapshot_refresh_lock: tokio::sync::Mutex::new(()),
            dev_snapshot_cache: parking_lot::RwLock::new(None),
            dev_snapshot_cache_epoch: AtomicU64::new(0),
            dev_snapshot_version: AtomicU64::new(0),
            dev_recent: Default::default(),
            preview_bulk_epoch: AtomicU64::new(0),
            preview_last_paint: DashMap::new(),
            #[cfg(test)]
            economy_reads: AtomicU64::new(0),
            #[cfg(test)]
            encirclement_copies: AtomicU64::new(0),
            detail_economy: DashMap::new(),
            factions_refresh_lock: tokio::sync::Mutex::new(()),
            factions_cache: parking_lot::RwLock::new(None),
            factions_cache_epoch: AtomicU64::new(0),
            player_rankings_refresh_lock: tokio::sync::Mutex::new(()),
            player_rankings_cache: parking_lot::RwLock::new(None),
            player_rankings_cache_epoch: AtomicU64::new(0),
            player_rankings_inflight_mutations: AtomicUsize::new(0),
            encirclement_refresh_lock: tokio::sync::Mutex::new(()),
            encirclement_cache: parking_lot::RwLock::new(None),
            encirclement_cache_epoch: AtomicU64::new(0),
            online_users_refresh_lock: tokio::sync::Mutex::new(()),
            online_users_cache: parking_lot::RwLock::new(None),
            online_users_cache_epoch: AtomicU64::new(0),
            diplomacy_refresh_lock: tokio::sync::Mutex::new(()),
            diplomacy_cache: parking_lot::RwLock::new(None),
            diplomacy_cache_epoch: AtomicU64::new(0),
            timelapse_frames_refresh_lock: tokio::sync::Mutex::new(()),
            timelapse_frames_epoch: AtomicU64::new(0),
            timelapse_season_epochs: Default::default(),
            timelapse_frames_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            faction_port_seas_global_version: AtomicU64::new(0),
            faction_port_seas_versions: DashMap::new(),
            faction_port_seas_cache: DashMap::new(),
            encirclement_diag_sem: Arc::new(tokio::sync::Semaphore::new(8)),
            public_cell_diag_sem: Arc::new(tokio::sync::Semaphore::new(4)),
            log_search_sem: Arc::new(tokio::sync::Semaphore::new(6)),
            turnstile_http_client,
            turnstile_verify_url: crate::turnstile::DEFAULT_SITEVERIFY_URL.to_string(),
            ws_total_slots: AtomicUsize::new(0),
            ws_finalizing: AtomicUsize::new(0),
            ws_anon_slots: AtomicUsize::new(0),
            ws_user_slots: DashMap::new(),
            online_count: AtomicUsize::new(0),
            anon_online_count: AtomicUsize::new(0),
            ws_ip_counts: DashMap::new(),
            ws_user_counts: DashMap::new(),
            ws_presence_lock: parking_lot::RwLock::new(()),
            #[cfg(test)]
            before_disconnect_hook: Mutex::new(None),
            access_stats: parking_lot::Mutex::new(access_stats::AccessStats::new(Utc::now().timestamp() / 60)),
            #[cfg(test)]
            access_minute_override: AtomicI64::new(0),
            ws_user_senders: DashMap::new(),
            ws_token_index: DashMap::new(),
            online_users_notify: Notify::new(),
            online_users_watch: watch::channel(Arc::new(Vec::new())).0,
            online_users_broadcaster_started: AtomicBool::new(false),
            #[cfg(test)]
            online_users_debounce_cycles: AtomicU64::new(0),
            #[cfg(test)]
            online_users_debounce_done: Notify::new(),
            admin_stream_count: AtomicUsize::new(0),
            pending_last_disconnected: DashMap::new(),
            pending_client_meta: DashMap::new(),
            client_meta_seq: AtomicU64::new(1),
            client_meta_flush_lock: tokio::sync::RwLock::new(()),
            reverse_dns_cache: DashMap::new(),
            reverse_dns_sem: Arc::new(tokio::sync::Semaphore::new(4)),
            ws_broadcast_lag_count: AtomicU64::new(0),
            ws_broadcast_event_lag_count: AtomicU64::new(0),
            ws_direct_drop_count: AtomicU64::new(0),
            ws_direct_overflow_count: AtomicU64::new(0),
            vapid_keys: RwLock::new(None),
            push_disabled: AtomicBool::new(false),
            push_tx,
            push_rx: Mutex::new(Some(push_rx)),
            web_push_sent_count: Arc::new(AtomicU64::new(0)),
            web_push_failed_count: Arc::new(AtomicU64::new(0)),
            web_push_dropped_count: AtomicU64::new(0),
            ws_conn_seq: AtomicU64::new(1),
            boot_nonce: rand::random::<u64>(),
            debug_bot_session_tokens: DashMap::new(),
        }
    }

    /// ユーザー・勢力一覧の世代識別子（シーズン・起動識別子・盤面世代・永続リセット世代）を返す
    pub async fn current_entity_generation_in_executor<'e, E: sqlx::SqliteExecutor<'e>>(
        &self,
        executor: E,
    ) -> Result<String, sqlx::Error> {
        let season_id = self.current_season_id();
        let map_gen = self.map_generation.load(Ordering::Acquire);
        let db_entity_gen: i64 =
            sqlx::query_scalar("SELECT value FROM game_settings WHERE key = 'entity_generation'")
                .fetch_optional(executor)
                .await?
                .and_then(|v: String| v.trim().parse::<i64>().ok())
                .unwrap_or(0);
        Ok(format!(
            "s{}-b{:016x}-m{}-e{}",
            season_id, self.boot_nonce, map_gen, db_entity_gen
        ))
    }

    pub async fn current_entity_generation(&self) -> Result<String, sqlx::Error> {
        self.current_entity_generation_in_executor(&self.pool).await
    }

    /// タイムラプス撮影用の単調増加シーケンス番号を採番する（action_mutex 保持下で呼ぶ）
    pub(super) fn next_timelapse_capture_seq(&self) -> u64 {
        self.timelapse_capture_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 再起動時の未確定撮影復元に合わせて撮影シーケンス番号の下限を進める
    pub(crate) fn advance_timelapse_capture_seq_at_least(&self, min_seq: u64) {
        self.timelapse_capture_seq.fetch_max(min_seq, Ordering::AcqRel);
    }

    /// シャットダウン通知用の Receiver を購読する
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// サーバーがシャットダウン処理中かどうかを返す
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire) || *self.shutdown_tx.borrow()
    }

    /// 全タスクおよび WebSocket 接続へシャットダウンを通知する
    pub fn trigger_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        let _ = self.shutdown_tx.send_replace(true);
    }

    /// バックグラウンドタスク異常終了を記録する
    pub fn mark_bg_task_failed(&self) {
        self.bg_tasks_alive.store(false, Ordering::Release);
    }

    /// バックグラウンドタスク群が正常稼働中かを返す
    pub fn are_bg_tasks_alive(&self) -> bool {
        self.bg_tasks_alive.load(Ordering::Acquire)
    }

    /// Argon2id 同時実行数制限セマフォからパーミットを取得する（3秒でタイムアウト）
    pub async fn acquire_argon2_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.argon2_semaphore.clone().acquire_owned(),
        )
        .await
        .ok()
        .and_then(Result::ok)
    }

    /// 管理者ログイン専用 Argon2id セマフォからパーミットを取得する（3秒でタイムアウト）
    pub async fn acquire_admin_argon2_permit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.admin_argon2_semaphore.clone().acquire_owned(),
        )
        .await
        .ok()
        .and_then(Result::ok)
    }

    /// 開催復帰や日程変更時の Tick 補完禁止境界（現在分の次の分）を単調非減少で算出する
    pub fn next_tick_catchup_min_minute(&self, now: chrono::DateTime<Utc>) -> i64 {
        let candidate = (now.timestamp() / 60) + 1;
        self.tick_catchup_min_minute
            .read()
            .map_or(candidate, |cur| cur.max(candidate))
    }

    #[cfg(test)]
    pub(crate) fn record_admin_auth_resolved(&self) {
        self.admin_auth_resolved_count.fetch_add(1, Ordering::AcqRel);
        self.admin_auth_resolved_notify.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_admin_auth_resolved(&self, expected: usize) {
        loop {
            let notified = self.admin_auth_resolved_notify.notified();
            if self.admin_auth_resolved_count.load(Ordering::Acquire) >= expected {
                return;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn record_admin_lock_wait(&self) {
        self.admin_lock_wait_count.fetch_add(1, Ordering::AcqRel);
        self.admin_lock_wait_notify.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_admin_lock_waits(&self, expected: usize) {
        loop {
            let notified = self.admin_lock_wait_notify.notified();
            if self.admin_lock_wait_count.load(Ordering::Acquire) >= expected {
                // 直後の lock().await が確実にポーリングされるよう1回譲る
                tokio::task::yield_now().await;
                return;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn record_timelapse_save_retry(&self, err: &str) {
        self.timelapse_save_retry_errors.lock().push(err.to_string());
        self.timelapse_save_retry_count.fetch_add(1, Ordering::AcqRel);
        self.timelapse_save_retry_notify.notify_waiters();
    }

    /// 指定ユーザーの AP 確定版を採番し、本人更新マーカも進める
    pub fn next_user_ap_version(&self, uid: i64) -> u64 {
        let ver = self.user_ap_sync_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.user_ap_sync_versions.insert(uid, ver);
        ver
    }

    /// 全員向け AP 更新（Tick・全体付与等）の版を採番し、全体更新マーカも進める
    pub fn next_global_ap_version(&self) -> u64 {
        let ver = self.user_ap_sync_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.global_ap_sync_seq.store(ver, Ordering::Release);
        ver
    }

    /// 指定ユーザーの初期 AP 読取に影響し得る `(全体更新版, 本人更新版)` を返す
    pub fn relevant_ap_sync_marker(&self, uid: i64) -> (u64, u64) {
        let global_ver = self.global_ap_sync_seq.load(Ordering::Acquire);
        let user_ver = self
            .user_ap_sync_versions
            .get(&uid)
            .map_or(0, |v| *v);
        (global_ver, user_ver)
    }

    #[cfg(test)]
    pub(crate) async fn wait_for_timelapse_save_retries(&self, expected: usize) {
        loop {
            let notified = self.timelapse_save_retry_notify.notified();
            if self.timelapse_save_retry_count.load(Ordering::Acquire) >= expected {
                return;
            }
            notified.await;
        }
    }
}

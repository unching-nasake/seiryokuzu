use crate::auth::{
    build_session_cookie, constant_time_eq, extract_client_ip_with_config,
    extract_cookie, generate_random_password, generate_session_token, hash_password,
    hash_session_token,
    validate_display_name, validate_new_password, verify_password, ADMIN_SESSION_TTL_SECS,
    MAX_PASSWORD_BYTES, USER_SESSION_TTL_SECS,
};
use crate::db::{
    fetch_distinct_log_seasons, war_pair,
    LOG_VISIBILITY_ADMIN_ONLY, LOG_VISIBILITY_DIPLOMACY_PARTIES, LOG_VISIBILITY_FACTION,
    LOG_VISIBILITY_FACTION_MANAGER, LOG_VISIBILITY_FACTION_MANAGER_ONLY, LOG_VISIBILITY_PUBLIC,
    insert_player_log, PlayerLogInput };
use crate::map_gen::{all_size_limits, MapGenParams};
use crate::palette::{PALETTE, SEA_COLOR_RGB};
use crate::protocol::{encode_cell_diff_batch, encode_event_json};
use crate::season::{format_synced_phase_setting, SeasonPhase};
use crate::state::{
    ApConfig, AppState, FACTIONS_CACHE_TTL_SECS, TIMELAPSE_MANUAL_COOLDOWN_SECS,
};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[derive(Default)]
struct PreparedBoardDiff {
    cells: Vec<(u16, u16, crate::board::Cell)>,
    payloads: Vec<(usize, Vec<u8>)>,
    chunk_ids: Vec<usize>,
}

/// 設定変更用の差分と保存用チャンクを同じ盤面から取得する。
async fn prepare_board_diff(
    state: &AppState,
    collect: impl FnOnce(&crate::board::Board) -> Vec<(u16, u16, crate::board::Cell)> + Send + 'static,
) -> Result<PreparedBoardDiff, Response> {
    let board = Arc::clone(&state.board);
    tokio::task::spawn_blocking(move || {
        let board = board.read();
        let cells = collect(&board);
        if cells.is_empty() {
            return PreparedBoardDiff::default();
        }
        let payloads = board.extract_chunks_bytes_with_diffs(&cells);
        let chunk_ids = payloads.iter().map(|(id, _)| *id).collect();
        PreparedBoardDiff { cells, payloads, chunk_ids }
    }).await.map_err(|e| api_internal_err("設定変更の盤面差分生成失敗", e))
}

/// メタデータ再同期要求イベントの JSON ペイロード
const METADATA_RESYNC_EVENT_JSON: &str = r#"{"type":"metadata_resync_required"}"#;
/// 公開行動ログ追加通知イベントの JSON ペイロード（全体公開ログ追加時のライブ更新用）
const PUBLIC_LOG_UPDATED_EVENT_JSON: &str = r#"{"type":"public_log_updated"}"#;

/// クライアント切断・HTTP タイムアウト・シャットダウン待機打ち切りで DB コミットとインメモリ反映が
/// 分断されるのを防ぐため、重要変更の臨界区間を独立タスクで完了まで実行する
pub(in crate::api) async fn run_uncancellable_mutation<F>(fut: F) -> Response
where
    F: std::future::Future<Output = Response> + Send + 'static,
{
    match tokio::spawn(fut).await {
        Ok(resp) => resp,
        Err(e) => api_internal_err("更新タスクの実行に失敗しました", e),
    }
}

/// 戻り値が Result<T, Response> の重要変更をクライアント切断等から保護する
#[allow(clippy::result_large_err)]
pub(super) async fn run_uncancellable_result<T, F>(fut: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, Response>> + Send + 'static,
{
    match tokio::spawn(fut).await {
        Ok(res) => res,
        Err(e) => Err(api_internal_err("更新タスクの実行に失敗しました", e)),
    }
}

/// API エラーレスポンス生成ヘルパ
fn api_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

/// 機械判定用エラーコード付き API エラーレスポンス生成ヘルパ
fn api_err_with_code(status: StatusCode, code: &str, msg: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": msg.into(), "code": code })),
    )
        .into_response()
}

/// 内部エラーをログに記録し、詳細を隠蔽した汎用 500 レスポンスを返す
fn api_internal_err(context: &str, err: impl std::fmt::Display) -> Response {
    tracing::error!("{}: {}", context, err);
    api_err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "サーバー内部エラーが発生しました",
    )
}

/// 勢力 ID を 1..=MAX_FACTION_ID の範囲で検証し u16 に変換
#[allow(clippy::result_large_err)]
fn validate_faction_id_u16(id: i64) -> Result<u16, Response> {
    if id < 1 || id > crate::board::MAX_FACTION_ID as i64 {
        return Err(api_err(StatusCode::BAD_REQUEST, "無効な勢力IDです"));
    }
    u16::try_from(id).map_err(|_| api_err(StatusCode::BAD_REQUEST, "無効な勢力IDです"))
}

/// 開催フェーズ中であることを検証し、準備・凍結フェーズ時は 403 Forbidden を返す
#[allow(clippy::result_large_err)]
fn ensure_active_phase(phase: SeasonPhase, action_desc: &str) -> Result<(), Response> {
    match phase {
        SeasonPhase::Active => Ok(()),
        SeasonPhase::Preparation => Err(api_err(
            StatusCode::FORBIDDEN,
            format!("準備フェーズ中は{}できません", action_desc),
        )),
        SeasonPhase::Frozen => Err(api_err(
            StatusCode::FORBIDDEN,
            format!("凍結フェーズ中は{}できません", action_desc),
        )),
    }
}

/// Authorization ヘッダから Bearer トークンを抽出（空トークンは無視）
fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let val = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    val.strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Cookie 優先でユーザーセッショントークンを抽出（Authorization ヘッダフォールバック）
fn extract_token(headers: &HeaderMap) -> Option<String> {
    if let Some(tok) = extract_cookie(headers, "seiryokuzu_session") {
        return Some(tok);
    }
    extract_bearer_token(headers)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FactionReadVersion {
    pub(crate) season_id: i64,
    pub(crate) map: u64,
    pub(crate) board: u64,
    pub(crate) dev: u64,
    pub(crate) factions_epoch: u64,
    pub(crate) diplomacy_epoch: u64,
    pub(crate) settlement_elapsed: u16,
    pub(crate) action_idle_gen: Option<u64>,
}

impl FactionReadVersion {
    pub(crate) fn capture(state: &AppState) -> Self {
        Self {
            season_id: state.current_season_id(),
            map: state.map_generation.load(Ordering::Acquire),
            board: state.snapshot_version.load(Ordering::Acquire),
            dev: state.dev_snapshot_version.load(Ordering::Acquire),
            factions_epoch: state.factions_cache_epoch.load(Ordering::Acquire),
            diplomacy_epoch: state.diplomacy_cache_epoch.load(Ordering::Acquire),
            settlement_elapsed: state.point_settlement_elapsed_ticks.load(Ordering::Acquire),
            action_idle_gen: state.action_mutex.idle_generation(),
        }
    }

    pub(crate) fn unchanged(&self, state: &AppState) -> bool {
        // DB コミットから盤面・開発度・決算カウント・キャッシュ反映までの途中および完了後の競合をすべて検知する
        self.action_idle_gen.is_some()
            && state.action_mutex.idle_generation() == self.action_idle_gen
            && self.season_id == state.current_season_id()
            && self.map == state.map_generation.load(Ordering::Acquire)
            && self.board == state.snapshot_version.load(Ordering::Acquire)
            && self.dev == state.dev_snapshot_version.load(Ordering::Acquire)
            && self.factions_epoch == state.factions_cache_epoch.load(Ordering::Acquire)
            && self.diplomacy_epoch == state.diplomacy_cache_epoch.load(Ordering::Acquire)
            && self.settlement_elapsed == state.point_settlement_elapsed_ticks.load(Ordering::Acquire)
    }
}

/// セッショントークンからユーザーIDを解決（キャッシュ・有効期限検証付き、DB障害を区別）
async fn try_resolve_user_id(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<i64>, sqlx::Error> {
    let Some(tok) = extract_token(headers) else {
        return Ok(None);
    };
    state.try_resolve_active_user_session(&tok).await
}

/// IP レートリミットを先に検証し、続いてユーザー認証とアカウント単位レートリミットを検証する
#[allow(clippy::result_large_err)]
async fn authenticate_user_with_rate_limit(
    state: &AppState,
    addr: SocketAddr,
    headers: &HeaderMap,
) -> Result<i64, Response> {
    let ip = extract_client_ip_with_config(addr, headers, &state.config);
    if !state.ip_limiter.check_and_consume(&ip) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "リクエスト制限を超過しました (IP: 最大10 req/sec)",
        ));
    }
    let uid = match try_resolve_user_id(state, headers).await {
        Ok(Some(uid)) => uid,
        Ok(None) => return Err(api_err(StatusCode::UNAUTHORIZED, "ログインが必要です")),
        Err(e) => {
            tracing::warn!("API認証時のセッション照会に失敗しました: {}", e);
            return Err(api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "認証状態の確認に一時失敗しました。しばらく待ってから再試行してください",
            ));
        }
    };
    if !state.account_limiter.check_and_consume(&uid.to_string()) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "リクエスト制限を超過しました (アカウント: 最大10 req/sec)",
        ));
    }
    Ok(uid)
}

/// 仮消費した枠は確定前の早期 return やキャンセル時に返却する。
struct RateLimitRefundGuard<F: Fn()> {
    refund: F,
    armed: bool,
}

impl<F: Fn()> RateLimitRefundGuard<F> {
    fn consume(mut self) {
        self.armed = false;
    }
}

impl<F: Fn()> Drop for RateLimitRefundGuard<F> {
    fn drop(&mut self) {
        if self.armed { (self.refund)(); }
    }
}

#[allow(clippy::result_large_err)]
fn check_rate_limit(state: &AppState, ip: &str) -> Result<(), Response> {
    if !state.ip_limiter.check_and_consume(ip) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "リクエスト制限を超過しました (IP: 最大10 req/sec)",
        ));
    }
    Ok(())
}

/// 読み取り系エンドポイント向けのレートリミットを検証
#[allow(clippy::result_large_err)]
fn check_read_rate_limit(state: &AppState, ip: &str) -> Result<(), Response> {
    if !state.read_limiter.check_and_consume(ip) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "リクエスト制限を超過しました。しばらく待ってから再試行してください",
        ));
    }
    Ok(())
}

/// タイムラプス一括保存向けのレートリミットを検証
#[allow(clippy::result_large_err)]
fn check_timelapse_export_rate_limit(state: &AppState, ip: &str) -> Result<(), Response> {
    if !state.timelapse_export_limiter.check_and_consume(ip) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "タイムラプス保存のレート制限を超過しました。しばらく待ってから再試行してください",
        ));
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
fn check_log_search_rate_limit(state: &AppState, ip: &str) -> Result<(), Response> {
    if !state.log_search_limiter.check_and_consume(ip) {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "ログ検索のレート制限を超過しました。しばらく待ってから再試行してください",
        ));
    }
    Ok(())
}

mod abandon;
pub(crate) mod admin;
mod admin_debug;
mod auth_api;
mod session_rotation;
use session_rotation::{rotate_session, SessionOwner};
mod cession;
mod campaigns;
mod alliances;
pub(crate) use alliances::{plan_alliance_supply, publish_alliance_supply, reconcile_alliance_wars};
mod protectorates;
mod diplomacy;
mod points;
#[cfg(test)]
pub(crate) use points::distribute_faction_ap_with_sampler;
mod faction_settings;
mod factions;
mod logs;
mod timelapse_api;
mod phase;
mod public;
mod secession;

use admin::{
    apply_cleared_faction_board_with_painters_in_memory, broadcast_cleared_faction_board,
    dissolve_and_sync, resolve_admin, Dissolution,
};
#[cfg(test)]
use admin::{apply_rules_config_change_at, extract_admin_token};
#[cfg(test)]
use auth_api::load_user_profile;
use auth_api::{faction_read_session, verify_write_session};
use crate::db::save_setting_in_tx;
#[cfg(test)]
pub(crate) use phase::apply_phase_override_change_at;
#[cfg(test)]
pub(crate) use phase::apply_phase_override_change_with_clock;
#[cfg(test)]
pub(crate) use admin::apply_rules_config_change_with_clock;
use factions::{
    collect_faction_member_uids_ex, collect_faction_member_uids_except_ex,
    collect_faction_names_pair_ex,
    collect_two_factions_member_uids_ex,
    fetch_user_faction_role_ex, format_cooldown_remaining,
    normalized_faction_pair, remaining_cooldown_secs, UserFactionRole,
};

pub use abandon::*;
pub use admin::*;
pub use admin_debug::*;
pub use auth_api::*;
pub use cession::*;
pub use campaigns::*;
pub use alliances::*;
pub use protectorates::*;
pub use diplomacy::*;
pub use points::*;
pub use faction_settings::*;
pub use factions::*;
pub use logs::*;
pub use timelapse_api::*;
pub use phase::*;
pub use public::*;
pub use secession::*;

#[cfg(test)]
mod tests;

// HTTP リクエストが中断されても、計算終了まで実行枠を保持する。
fn spawn_argon2<T: Send + 'static>(
    permit: tokio::sync::OwnedSemaphorePermit,
    compute: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        compute()
    })
}

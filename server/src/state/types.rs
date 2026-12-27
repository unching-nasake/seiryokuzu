use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, Notify};

pub const DEFAULT_INITIAL_AP: i64 = 100;
pub const DEFAULT_MAX_AP: i64 = 10_000;
pub const DEFAULT_TICK_AP_MIN: i64 = 10;
pub const DEFAULT_TICK_AP_MAX: i64 = 50;
pub const DEFAULT_FACTION_NAME_MAX_LEN: usize = 16;
pub const MAX_FACTION_NAME_MAX_LEN: usize = 16;
/// デフォルトのゲームタイトル
pub const DEFAULT_GAME_TITLE: &str = "勢力図";
/// ゲームタイトルの最大文字数
pub const MAX_GAME_TITLE_LEN: usize = 32;
/// デフォルトの勢力ポイント単位文字列
pub const DEFAULT_POINT_UNIT: &str = "💰️";
/// 勢力ポイント単位文字列の最大文字数（絵文字・異体字セレクタ対応）
pub const MAX_POINT_UNIT_LEN: usize = 2;

/// 勢力ポイント単位文字列の前後空白を除去し、空文字・文字数上限・制御文字を検証して返す
pub fn normalize_and_validate_point_unit(raw: &str) -> Result<String, String> {
    validate_point_unit_length(raw, MAX_POINT_UNIT_LEN)
}

pub(crate) fn validate_point_unit_length(raw: &str, limit: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ポイント単位を入力してください".into());
    }
    if trimmed.chars().count() > limit {
        return Err(format!(
            "ポイント単位は {} 文字以内で入力してください",
            limit
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("ポイント単位に制御文字は使用できません".into());
    }
    Ok(trimmed.to_string())
}

/// ゲームタイトルの前後空白を除去し、空文字・文字数上限・制御文字を検証して返す
pub fn normalize_and_validate_game_title(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("ゲームタイトルを入力してください".into());
    }
    if trimmed.chars().count() > MAX_GAME_TITLE_LEN {
        return Err(format!(
            "ゲームタイトルは {} 文字以内で入力してください",
            MAX_GAME_TITLE_LEN
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("ゲームタイトルに制御文字は使用できません".into());
    }
    Ok(trimmed.to_string())
}

pub const MAX_SESSION_CACHE_ENTRIES: usize = 10_000;
pub const MAX_WS_TOTAL: usize = 2_000;
pub const MAX_WS_ANON_TOTAL: usize = 500;
pub const MAX_WS_PER_IP: usize = 10;
pub const MAX_WS_PER_USER: usize = 5;
/// Argon2id 同時ハッシュ・検証の上限数（OOM 防止）
pub const MAX_CONCURRENT_ARGON2: usize = 8;
/// 管理者ログイン専用 Argon2id 同時検証枠（公開ログイン輻輳時の緊急アクセス確保用）
pub const MAX_CONCURRENT_ADMIN_ARGON2: usize = 2;
/// 1シーズンあたりのタイムラプス保存フレーム上限数（ルール上限 MAX_TICKS_LIMIT 連動の安全弁）
pub const MAX_TIMELAPSE_FRAMES_PER_SEASON: i64 = crate::board::MAX_TICKS_LIMIT as i64;
/// タイムラプス一括エクスポート時の総圧縮サイズ上限（512 MiB、長期開催対応）
pub const MAX_TIMELAPSE_BUNDLE_GZ_BYTES: u64 = 512 * 1024 * 1024;
/// タイムラプス一括エクスポートの同時実行数上限
pub const MAX_CONCURRENT_TIMELAPSE_EXPORTS: usize = 4;
/// タイムラプス一括エクスポートのストリーミング全体タイムアウト（秒）
pub const TIMELAPSE_BUNDLE_STREAM_TIMEOUT_SECS: u64 = 300;
/// タイムラプス一括エクスポートの1チャンク送信アイドルタイムアウト（秒、低速読み取りによる枠占有防止）
pub const TIMELAPSE_BUNDLE_CHUNK_SEND_TIMEOUT_SECS: u64 = 15;
/// 敵中核マス奪取アラートの同一攻撃・防衛ペア間クールダウン（秒）
pub const CORE_ATTACK_ALERT_COOLDOWN_SECS: u64 = 30;
/// 管理者によるタイムラプス手動撮影のクールダウン（秒）
pub const TIMELAPSE_MANUAL_COOLDOWN_SECS: u64 = 10;
/// 管理者によるオンライン DB バックアップ手動実行のクールダウン（秒）
pub const DB_BACKUP_COOLDOWN_SECS: u64 = 30;
/// マス色変更の簡易監査ログ記録クールダウン（秒）
pub const RECOLOR_LOG_COOLDOWN_SECS: u64 = 60;
/// 1ユーザーの同時未処理参加申請上限数
pub const MAX_PENDING_JOIN_REQUESTS_PER_USER: i64 = 1;
/// 停戦却下後の再提案クールダウン（秒）
pub const CEASEFIRE_REJECT_COOLDOWN_SECS: u64 = 180;
/// 停戦成立後の同ペア再提案クールダウン（秒）
pub const CEASEFIRE_ACCEPT_COOLDOWN_SECS: u64 = 300;
/// 戦役ごとの同一宛先への参戦要請間隔（秒）
pub const CAMPAIGN_JOIN_REQUEST_COOLDOWN_SECS: u64 = 300;
/// 停戦取り下げ後の再提案クールダウン（秒）
pub const CEASEFIRE_CANCEL_COOLDOWN_SECS: u64 = 30;
/// 割譲却下後の再提案クールダウン（秒）
pub const CESSION_REJECT_COOLDOWN_SECS: u64 = 60;
/// 割譲成立後の同ペア再提案クールダウン（秒）
pub const CESSION_ACCEPT_COOLDOWN_SECS: u64 = 30;
/// 割譲取り下げ後の再提案・再要求クールダウン（秒）
pub const CESSION_CANCEL_COOLDOWN_SECS: u64 = 30;
/// 非カラー勢力設定変更クールダウン（秒）
pub const FACTION_SETTINGS_COOLDOWN_SECS: u64 = 15;
/// 勢力名変更クールダウン（秒）
pub const FACTION_RENAME_COOLDOWN_SECS: u64 = 60;
/// 個別権限変更クールダウン（秒）
pub const FACTION_PERM_COOLDOWN_SECS: u64 = 15;
/// 自由参加勢力の参加・脱退通知／ログ連打抑止クールダウン（秒）
pub const FACTION_MEMBERSHIP_NOTIFY_COOLDOWN_SECS: u64 = 60;
/// 1ティック全ユーザー合計の Targeted セル走査バジェット上限
pub const MAX_AUTO_PAINT_TICK_TOTAL_SCAN_CELLS: usize = 500_000;
/// 1ティックの自動塗り処理時間バジェット上限（ミリ秒）
pub const MAX_AUTO_PAINT_TICK_DURATION_MS: u64 = 1_500;

pub const DEFAULT_ENDGAME_THRESHOLD_PCT: u8 = 20;
pub const DEFAULT_ENDGAME_AP_MULTIPLIER: f64 = 2.0;
/// サーバー再起動を跨いで盤面バージョンを単調増加させるためのエポック上位ビットシフト量
pub const SNAPSHOT_VERSION_EPOCH_SHIFT: u32 = 32;
/// 勢力一覧 JSON のインメモリキャッシュ有効期間（秒）
pub const FACTIONS_CACHE_TTL_SECS: u64 = 2;

/// 管理者コンソールから動的に変更可能な AP 設定
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ApConfig {
    pub initial_ap: i64,
    pub max_ap: i64,
    pub refill_min: i64,
    pub refill_max: i64,
    pub endgame_threshold_pct: u8,
    pub endgame_ap_multiplier: f64,
}

impl Default for ApConfig {
    fn default() -> Self {
        Self {
            initial_ap: DEFAULT_INITIAL_AP,
            max_ap: DEFAULT_MAX_AP,
            refill_min: DEFAULT_TICK_AP_MIN,
            refill_max: DEFAULT_TICK_AP_MAX,
            endgame_threshold_pct: DEFAULT_ENDGAME_THRESHOLD_PCT,
            endgame_ap_multiplier: DEFAULT_ENDGAME_AP_MULTIPLIER,
        }
    }
}

impl ApConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=10_000).contains(&self.max_ap) {
            return Err("AP上限は 1〜10000 の範囲で指定してください".into());
        }
        if self.initial_ap < 0 || self.initial_ap > self.max_ap {
            return Err(format!(
                "初期APは 0〜{}（AP上限）の範囲で指定してください",
                self.max_ap
            ));
        }
        if self.refill_min < 0 || self.refill_max > self.max_ap || self.refill_min > self.refill_max
        {
            return Err(
                "AP補充ランダム範囲は 0 <= 最小 <= 最大 <= AP上限 となるように指定してください"
                    .into(),
            );
        }
        if self.endgame_threshold_pct > 100 {
            return Err("終盤APブースト発動ライン（残り%）は 0〜100 の範囲で指定してください".into());
        }
        if !(1.0..=10.0).contains(&self.endgame_ap_multiplier)
            || !self.endgame_ap_multiplier.is_finite()
        {
            return Err("終盤APブースト倍率は 1.0〜10.0 の範囲で指定してください".into());
        }
        Ok(())
    }

    /// 終盤ブースト適用有無に応じた実効 (max_ap, refill_min, refill_max) を返す（終盤ブーストは補充量のみ倍率適用し、AP上限は変更しない）
    pub fn effective_bounds(&self, boost_active: bool) -> (i64, i64, i64) {
        if !boost_active || self.endgame_threshold_pct == 0 || self.endgame_ap_multiplier <= 1.0 {
            return (self.max_ap, self.refill_min, self.refill_max);
        }
        let eff_max = self.max_ap;
        let eff_min = ((self.refill_min as f64) * self.endgame_ap_multiplier)
            .round()
            .clamp(0.0, eff_max as f64) as i64;
        let eff_refill_max = ((self.refill_max as f64) * self.endgame_ap_multiplier)
            .round()
            .clamp(eff_min as f64, eff_max as f64) as i64;
        (eff_max, eff_min, eff_refill_max)
    }

    /// 終盤 AP ブースト発動時の行動ログ文言を生成する
    pub fn endgame_boost_log_summary(&self) -> String {
        format!(
            "終盤APブースト発動（補充×{:.1}）",
            self.endgame_ap_multiplier
        )
    }

    /// 上限内にクランプした初期APの固定値を返す
    pub fn initial_ap_clamped(&self) -> i64 {
        self.initial_ap.clamp(0, self.max_ap)
    }
}

/// 外交公開情報のインメモリキャッシュエントリ
pub struct CachedDiplomacyPublic {
    pub season_id: i64,
    pub map_generation: u64,
    pub clock_ticks: i64,
    pub cached_at: Instant,
    pub campaigns: Vec<serde_json::Value>,
    pub alliances: Vec<serde_json::Value>,
    pub protectorates: Vec<serde_json::Value>,
    pub wars: Vec<serde_json::Value>,
    pub ceasefire_proposals: Vec<serde_json::Value>,
    pub truces: Vec<serde_json::Value>,
}

/// 盤面スナップショットのインメモリ gzip キャッシュ
pub struct CachedSnapshot {
    pub map_generation: u64,
    pub version: u64,
    pub cache_epoch: u64,
    pub board_width: usize,
    pub board_height: usize,
    pub gz_bytes: Bytes,
    pub cached_at: Instant,
}

/// 個別ユーザー WebSocket 送信チャネルと溢れ・失効通知状態
pub struct WsDirectSender {
    pub conn_id: u64,
    pub token: String,
    pub expires_at_unix: i64,
    pub tx: mpsc::Sender<Bytes>,
    pub overflowed: Arc<AtomicBool>,
    pub overflow_notify: Arc<Notify>,
    pub revoked: Arc<AtomicBool>,
    pub revoked_notify: Arc<Notify>,
    pub suppress_disconnect_record: Arc<AtomicBool>,
}

/// WS 接続側が自身の個別失効状態をロックフリー監視するためのハンドル
pub struct WsSenderHandle {
    pub conn_id: u64,
    pub expires_at_unix: i64,
    pub revoked: Arc<AtomicBool>,
    pub revoked_notify: Arc<Notify>,
    pub suppress_disconnect_record: Arc<AtomicBool>,
}

impl WsSenderHandle {
    pub fn can_send_direct(&self, now_unix: i64) -> bool {
        !self.revoked.load(Ordering::Acquire)
            && now_unix < self.expires_at_unix
    }
}

/// 直前に保存したタイムラプスフレームの差分エンコード基準状態（`timelapse_write_lock` 保持下で管理）
pub struct LastTimelapseState {
    pub season_id: i64,
    pub map_generation: u64,
    pub capture_seq: u64,
    pub board_width: usize,
    pub board_height: usize,
    pub keyframe_id: i64,
    pub delta_count: usize,
    pub last_raw_bytes: Arc<Vec<u8>>,
    /// 同一シーズン・マップ世代で直近記録済みの勢力名マップ（毎保存時の全行 SELECT 回避用）
    pub latest_faction_names: HashMap<i64, String>,
    /// 同一シーズン・マップ世代で直近記録済みの勢力色マップ（毎保存時の全行 SELECT 回避用）
    pub latest_faction_colors: HashMap<i64, i64>,
    /// 同一シーズン・マップ世代で直近記録済みの同盟スナップショット JSON（変更時のみ追記するため）
    pub latest_alliances_json: Option<String>,
    /// 同一シーズン・マップ世代で直近記録済みの外交スナップショット JSON（差分記録用）
    pub latest_diplomacy_state_json: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TickSummary {
    pub tick_number: u32,
    pub promoted_cores: usize,
    pub expired_old_cores: usize,
    pub encircled_captures: usize,
    pub changed_cell_count: usize,
    pub newly_extinct_factions: Vec<i64>,
}

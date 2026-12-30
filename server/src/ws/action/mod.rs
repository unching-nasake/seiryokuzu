mod commit;
mod develop;
pub(super) mod paint;
mod recolor;

pub(crate) use paint::peek_batch_discount_rounding_debt_snapshot;
#[cfg(test)]
pub(crate) use paint::peek_batch_discount_rounding_debt_with_ttl_ms;

use crate::auth::AdaptiveRateLimitResult;
use crate::board::{ActionError, ActionKind, ActionMode, Cell};
use crate::protocol::{
    encode_action_result, encode_event_json, encode_wire_ap, ClientActionMsg, AP_UNCHANGED,
    STATUS_ERROR,
};
use crate::season::SeasonPhase;
use crate::state::AppState;
use sqlx::Row;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

/// 塗装・色変更アクション実行前に取得・検証した操作者・所属勢力コンテキスト
pub(super) struct ActorFactionContext {
    /// 同盟経由で領有勢力を切り替えても、割引残高と終了確認は操作時の所属に紐づく。
    pub(super) actor_faction_id: u16,
    pub(super) current_ap: i64,
    pub(super) current_ap_wire: u32,
    pub(super) username: String,
    pub(super) my_faction_id: u16,
    pub(super) my_faction_i64: i64,
    pub(super) faction_name: String,
    pub(super) faction_color_id: u8,
    pub(super) initial_core_used: i64,
    pub(super) my_protection_remaining_ticks: i64,
    pub(super) allied: bool,
    pub(super) can_declare_war: bool,
    pub(super) can_recolor_eff: bool,
}

/// 操作ユーザーの保有 AP・現シーズン所属勢力・権限を一括取得・検証する
pub(super) async fn load_actor_faction_context(
    state: &AppState,
    uid: i64,
    season_id: i64,
) -> Result<ActorFactionContext, Vec<u8>> {
    let info_row = match sqlx::query(
        r#"
        SELECT
            u.ap, u.faction_id, u.username,
            f.id AS f_id, f.name AS f_name, f.color_id AS f_color_id,
            (EXISTS(SELECT 1 FROM alliance_members WHERE season_id=f.season_id AND faction_id=f.id)
             OR EXISTS(SELECT 1 FROM protectorates WHERE season_id=f.season_id AND (suzerain_faction_id=f.id OR protectorate_faction_id=f.id))) allied,
            f.leader_user_id AS f_leader_user_id, f.initial_core_used AS f_initial_core_used,
            f.allow_member_declare_war AS f_allow_member_declare_war,
            f.allow_member_recolor AS f_allow_member_recolor,
            f.protection_remaining_ticks AS f_protection_remaining_ticks,
            fm.is_vice_leader AS fm_is_vice_leader
        FROM users u
        -- 復旧後、初回Tickで所属が解消されるまでの滅亡勢力にも操作を許さない。
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ? AND f.is_extinct = 0
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "ユーザー情報が見つかりません",
            ));
        }
        Err(e) => {
            tracing::error!("ユーザー・勢力情報取得に失敗しました: {}", e);
            return Err(encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "サーバー内部エラーが発生しました",
            ));
        }
    };

    let current_ap: i64 = info_row.get("ap");
    let current_ap_wire = encode_wire_ap(current_ap);
    let my_faction_i64: i64 = info_row.get("faction_id");
    let username: String = info_row.get("username");

    if my_faction_i64 <= 0 {
        return Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "先に勢力を設立または勢力へ参加してください",
        ));
    }
    let Ok(my_faction_id) = u16::try_from(my_faction_i64) else {
        return Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "不正な勢力IDです",
        ));
    };
    let Some(_) = info_row.try_get::<Option<i64>, _>("f_id").ok().flatten() else {
        return Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "現シーズンの所属勢力が見つかりません",
        ));
    };

    let faction_name: String = info_row.get("f_name");
    let faction_color_id = info_row
        .get::<i64, _>("f_color_id")
        .clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8;
    let leader_user_id: i64 = info_row.get("f_leader_user_id");
    let initial_core_used: i64 = info_row.get("f_initial_core_used");
    let my_protection_remaining_ticks: i64 = info_row
        .try_get::<Option<i64>, _>("f_protection_remaining_ticks")
        .ok()
        .flatten()
        .unwrap_or(0);
    let is_leader_or_vice = leader_user_id == uid
        || info_row
            .try_get::<Option<i64>, _>("fm_is_vice_leader")
            .ok()
            .flatten()
            .is_some_and(|v| v != 0);
    let allow_member_declare_war = info_row
        .try_get::<Option<i64>, _>("f_allow_member_declare_war")
        .ok()
        .flatten()
        .unwrap_or(0)
        != 0;
    let allow_member_recolor = info_row
        .try_get::<Option<i64>, _>("f_allow_member_recolor")
        .ok()
        .flatten()
        .unwrap_or(0)
        != 0;

    Ok(ActorFactionContext {
        actor_faction_id: my_faction_id,
        current_ap,
        current_ap_wire,
        username,
        my_faction_id,
        my_faction_i64,
        faction_name,
        faction_color_id,
        initial_core_used,
        my_protection_remaining_ticks,
        allied: info_row.get("allied"),
        can_declare_war: is_leader_or_vice || allow_member_declare_war,
        can_recolor_eff: is_leader_or_vice || allow_member_recolor,
    })
}

pub(super) use super::batch_log::DeferredTerritoryLog;

/// action_mutex 待機後のセッション失効・マップ再生成/シーズン切替・旧クライアント所属変更を検知するための検証コンテキスト
#[derive(Clone, Copy)]
pub(super) struct ActionSessionContext<'a> {
    pub(super) session_token: &'a str,
    pub(super) revoked_flag: &'a AtomicBool,
    pub(super) expected_season_id: i64,
    pub(super) expected_map_generation: u64,
    /// 旧クライアント（期待所属未送信）向けの WS 接続上での既知所属勢力ID
    pub(super) known_faction_id: Option<&'a AtomicU16>,
    /// 旧クライアントで所属変更を検知した場合に WS を再接続・再同期させるフラグ
    pub(super) legacy_resync_close: Option<&'a AtomicBool>,
}

/// action_mutex 取得後に送信時の期待所属と現在所属の一致を確認する。
/// 旧クライアント（期待所属未送信）で接続中の所属変更を検知した場合は、
/// メタデータ再同期通知と安全な再接続経路を案内して操作を拒否する。
pub(super) fn verify_expected_faction_after_lock(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    actor: &ActorFactionContext,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> Result<(), Vec<u8>> {
    if let Some(expected_fid) = msg.expected_faction_id {
        if expected_fid == 0 || actor.my_faction_id != expected_fid {
            return Err(encode_action_result(
                STATUS_ERROR,
                actor.current_ap_wire,
                0,
                0,
                "所属勢力が変わりました。状態を確認してやり直してください",
            ));
        }
        if let Some(known) = session_ctx.and_then(|c| c.known_faction_id) {
            known.store(actor.my_faction_id, Ordering::Release);
        }
        return Ok(());
    }
    if let Some(ctx) = session_ctx {
        if let Some(known_ref) = ctx.known_faction_id {
            let known = known_ref.load(Ordering::Acquire);
            if known == 0 {
                known_ref.store(actor.my_faction_id, Ordering::Release);
            } else if known != actor.my_faction_id {
                state.send_event_to_users(
                    &[uid],
                    encode_event_json(r#"{"type":"metadata_resync_required"}"#),
                );
                if let Some(close_flag) = ctx.legacy_resync_close {
                    close_flag.store(true, Ordering::Release);
                }
                return Err(encode_action_result(
                    STATUS_ERROR,
                    actor.current_ap_wire,
                    0,
                    0,
                    "所属勢力が変わりました。再同期します",
                ));
            }
        }
    }
    Ok(())
}

/// セル操作を検証・適用し、結果バイナリフレームを返す
#[cfg(test)]
pub(crate) async fn process_cell_action(
    state: &AppState,
    ip: &str,
    user_id: Option<i64>,
    msg: ClientActionMsg,
) -> Vec<u8> {
    let Some(uid) = user_id else {
        return encode_action_result(STATUS_ERROR, AP_UNCHANGED, 0, 0, "操作にはログインが必要です");
    };
    process_cell_action_for_user(state, ip, uid, msg).await
}

/// 指定ユーザー ID に対してセル操作を検証・DB 永続化・盤面反映する
#[cfg(test)]
pub(crate) async fn process_cell_action_for_user(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
) -> Vec<u8> {
    process_cell_action_inner(state, ip, uid, msg, true, None).await
}

/// バッチ包囲割引の最大継続寿命（非割引マスを挟んだ無期限延長を防止）
pub(super) const BATCH_DISCOUNT_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(120);
/// 1 バッチあたりの最大割引適用ステップ数（盤面の最大 AP 規模に整合）
pub(super) const MAX_BATCH_DISCOUNT_STEPS: u32 = 10_000;

/// 複数選択バッチ内の攻撃ボーナス（包囲・防衛）累積計算状態（ログフラッシュとは独立してバッチ終了まで保持）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatchEncirclementDiscountState {
    pub(super) batch_id: u32,
    pub(super) season_id: i64,
    pub(super) map_generation: u64,
    pub(super) user_id: i64,
    pub(super) faction_id: u16,
    pub(super) encirclement_discount_pct: u8,
    pub(super) encirclement_capture_ticks: u8,
    pub(super) raw_cost_sum: u32,
    pub(super) net_cost_x100_sum: u64,
    pub(super) carried_debt: u64,
    /// 計算時に参照した残高世代（失効・置換後の別世代残高を誤差し引きしないため）
    pub(super) carried_debt_generation: u64,
    pub(super) discounted_cost_sum: u32,
    pub(super) started_at: tokio::time::Instant,
    pub(super) last_updated_at: tokio::time::Instant,
    pub(super) step_count: u32,
}

impl BatchEncirclementDiscountState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn matches_context(
        &self,
        batch_id: u32,
        season_id: i64,
        map_generation: u64,
        user_id: i64,
        faction_id: u16,
        encirclement_discount_pct: u8,
        encirclement_capture_ticks: u8,
    ) -> bool {
        self.batch_id == batch_id
            && self.season_id == season_id
            && self.map_generation == map_generation
            && self.user_id == user_id
            && self.faction_id == faction_id
            && self.encirclement_discount_pct == encirclement_discount_pct
            && self.encirclement_capture_ticks == encirclement_capture_ticks
    }

    pub(super) fn is_idle_expired(&self, timeout: std::time::Duration) -> bool {
        self.last_updated_at.elapsed() >= timeout
            || self.started_at.elapsed() >= BATCH_DISCOUNT_MAX_AGE
            || self.step_count >= MAX_BATCH_DISCOUNT_STEPS
    }
}

/// セル操作の内部実装（WS 経由では既に IP レートリミットを消費済みのため check_ip_limit=false を渡す）
pub(super) async fn process_cell_action_inner(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
    check_ip_limit: bool,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> Vec<u8> {
    process_cell_action_exec(
        state,
        ip,
        uid,
        msg,
        check_ip_limit,
        None,
        None,
        None,
        session_ctx,
    )
    .await
}

/// 複数選択バッチ用のセル操作内部実装（包囲攻撃ボーナスのバッチ合計累積割引付き・集約区間ID指定）
#[allow(clippy::too_many_arguments)]
pub(super) async fn process_cell_action_batch_with_segment(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
    check_ip_limit: bool,
    batch_id: u32,
    batch_segment_id: Option<String>,
    batch_discount_state: &mut Option<BatchEncirclementDiscountState>,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> (Vec<u8>, Option<DeferredTerritoryLog>) {
    let mut deferred = None;
    let reply = process_cell_action_exec(
        state,
        ip,
        uid,
        msg,
        check_ip_limit,
        Some(&mut deferred),
        batch_segment_id,
        Some((batch_id, batch_discount_state)),
        session_ctx,
    )
    .await;
    (reply, deferred)
}

/// 複数選択バッチ用のセル操作内部実装（既存テスト向けラッパー）
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) async fn process_cell_action_batch_with_discount(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
    check_ip_limit: bool,
    batch_id: u32,
    batch_discount_state: &mut Option<BatchEncirclementDiscountState>,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> (Vec<u8>, Option<DeferredTerritoryLog>) {
    process_cell_action_batch_with_segment(
        state,
        ip,
        uid,
        msg,
        check_ip_limit,
        batch_id,
        None,
        batch_discount_state,
        session_ctx,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn process_cell_action_exec(
    state: &AppState,
    ip: &str,
    uid: i64,
    msg: ClientActionMsg,
    check_ip_limit: bool,
    deferred_log: Option<&mut Option<DeferredTerritoryLog>>,
    batch_segment_id: Option<String>,
    mut batch_discount: Option<(u32, &mut Option<BatchEncirclementDiscountState>)>,
    session_ctx: Option<ActionSessionContext<'_>>,
) -> Vec<u8> {
    // 1. モード別の IP / アカウント単位レートリミット（管理画面の game_rules 設定を動的適用）
    if matches!(msg.mode, ActionMode::Recolor) {
        // 無効化時の一括解除後に旧設定で再集計しないよう、判定中だけ設定の読み取りロックを保つ。
        let rules_cfg = state.game_rules.read();
        let rec_burst = rules_cfg.recolor_burst as f64;
        let rec_rate = rules_cfg.recolor_max_per_sec as f64;
        if check_ip_limit
            && !state
                .action_ip_limiter
                .check_and_consume_with_rate(ip, rec_burst, rec_rate)
        {
            return encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "色変更の操作が速すぎます。少し待ってから再試行してください",
            );
        }
        // Recolor（コスト0）の連打による負荷・DB肥大化をユーザー別2段階＋全体上限リミッターで抑制する
        let count_window =
            std::time::Duration::from_secs(rules_cfg.recolor_penalty_window_minutes as u64 * 60);
        match state.recolor_limiter.check_and_consume_with_rate(
            &uid.to_string(),
            rec_burst,
            rec_rate,
            rules_cfg.recolor_penalty_threshold,
            count_window,
        ) {
            AdaptiveRateLimitResult::Allowed => {}
            AdaptiveRateLimitResult::RejectedNormal => {
                return encode_action_result(
                    STATUS_ERROR,
                    AP_UNCHANGED,
                    0,
                    0,
                    "色変更の操作が速すぎます。少し待ってから再試行してください",
                );
            }
            AdaptiveRateLimitResult::RejectedStrict => {
                return encode_action_result(
                    STATUS_ERROR,
                    AP_UNCHANGED,
                    0,
                    0,
                    "色変更が短時間に集中したため5分間レート制限を強化しています（操作が速すぎます）。少し待ってから再試行してください",
                );
            }
        }
        if rules_cfg.recolor_global_max_per_sec > 0 {
            let g = rules_cfg.recolor_global_max_per_sec as f64;
            if !state
                .recolor_global_limiter
                .check_and_consume_with_rate("global", g, g)
            {
                return encode_action_result(
                    STATUS_ERROR,
                    AP_UNCHANGED,
                    0,
                    0,
                    "サーバー全体で色変更が集中しているため一時的に制限しています。少し待ってから再試行してください",
                );
            }
        }
    } else {
        let rules_cfg = state.current_game_rules();
        let paint_burst = rules_cfg.paint_burst as f64;
        let paint_rate = rules_cfg.paint_max_per_sec as f64;
        if (check_ip_limit
            && !state
                .action_ip_limiter
                .check_and_consume_with_rate(ip, paint_burst, paint_rate))
            || !state.action_account_limiter.check_and_consume_with_rate(
                &uid.to_string(),
                paint_burst,
                paint_rate,
            )
        {
            return encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                &format!(
                    "リクエスト制限を超過しました (最大 {} req/sec)",
                    rules_cfg.paint_max_per_sec
                ),
            );
        }
    }

    // 2. 開催フェーズのみ打設・上書き・色変更を許可
    if state.current_phase() != SeasonPhase::Active {
        let phase_msg = match state.current_phase() {
            SeasonPhase::Preparation => "準備フェーズ中はドットを塗れません",
            SeasonPhase::Frozen => "盤面が凍結されているため操作できません",
            SeasonPhase::Active => "",
        };
        return encode_action_result(STATUS_ERROR, AP_UNCHANGED, 0, 0, phase_msg);
    }

    // 3. ミューテックス取得前に board.read() で明らかな範囲外・海マス・不正カラーを早期弾きする
    {
        let board = state.board.read();
        let x = msg.x as usize;
        let y = msg.y as usize;
        if x >= board.width || y >= board.height {
            return encode_action_result(STATUS_ERROR, AP_UNCHANGED, 0, 0, "盤面範囲外です");
        }
        let cell = board.cells[board.idx(x, y)];
        if !cell.is_land() {
            return encode_action_result(STATUS_ERROR, AP_UNCHANGED, 0, 0, "海マスは塗れません");
        }
    }

    // 4. 操作を直列化し、TOCTOU による二重消費や盤面・DB 不整合を防止する
    if state.is_shutting_down() {
        return encode_action_result(
            STATUS_ERROR,
            AP_UNCHANGED,
            0,
            0,
            "サーバーが停止処理中のため操作できません",
        );
    }
    // 呼び出し元の ws/connection.rs で直前に try_resolve_active_user_session 済みのため、ロック前は即時失効フラグのみ確認する
    if let Some(ctx) = session_ctx {
        if ctx.revoked_flag.load(Ordering::Acquire) {
            return encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "操作にはログインが必要です",
            );
        }
    }

    let recolor_actor = if matches!(msg.mode, ActionMode::Recolor) {
        if let Some(generation) = state.action_mutex.idle_generation() {
            let actor = load_actor_faction_context(state, uid, state.current_season_id()).await;
            Some((generation, actor))
        } else {
            None
        }
    } else {
        None
    };
    let mut preview = if matches!(msg.mode, ActionMode::Develop) {
        None
    } else {
        // 敵領土攻撃の discount 先読みが即座に sem 枠を確保できるよう、無主地陸地以外では await を挟まない
        let is_neutral_coast = matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored) && {
            let board = state.board.read();
            let (x, y) = (msg.x as usize, msg.y as usize);
            x < board.width
                && y < board.height
                && board.cells[board.idx(x, y)].is_land()
                && board.cells[board.idx(x, y)].faction_id == 0
                && crate::board::is_cell_coastal_4(&board.cells, board.width, board.height, x, y)
        };
        if is_neutral_coast {
            paint::prewarm_neutral_port_seas_if_needed(state, uid, msg).await;
        }
        paint::discount::preview_encirclement(state, uid, msg, batch_discount.is_some()).await
    };
    #[cfg(test)]
    if let Ok(gate) = PREVIEW_GATE.try_with(std::sync::Arc::clone) {
        assert!(preview.is_some());
        gate.wait().await;
        gate.wait().await;
    }
    let mut action_guard = state.action_mutex.lock().await;
    // 競合時は一度だけロック外で再計算。再競合時は従来の確定判定に戻す。
    if preview.as_ref().is_some_and(|p| !p.is_current(state)) {
        drop(action_guard);
        preview = paint::discount::preview_encirclement(state, uid, msg, batch_discount.is_some()).await;
        action_guard = state.action_mutex.lock().await;
    }
    if state.is_shutting_down() {
        return encode_action_result(
            STATUS_ERROR,
            AP_UNCHANGED,
            0,
            0,
            "サーバーが停止処理中のため操作できません",
        );
    }

    // ロック待機中にログアウト・セッション失効・シーズン切替/マップ再生成が起きていないか読み取り専用で再検証する
    if let Some(ctx) = session_ctx {
        if ctx.revoked_flag.load(Ordering::Acquire) {
            return encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "操作にはログインが必要です",
            );
        }
        match state
            .try_verify_active_user_session_readonly(ctx.session_token)
            .await
        {
            Ok(Some(resolved)) if resolved == uid => {}
            Ok(_) => {
                return encode_action_result(
                    STATUS_ERROR,
                    AP_UNCHANGED,
                    0,
                    0,
                    "操作にはログインが必要です",
                );
            }
            Err(e) => {
                tracing::warn!("アクションロック後のセッション検証でDB一時エラーが発生しました: {}", e);
                return encode_action_result(
                    STATUS_ERROR,
                    AP_UNCHANGED,
                    0,
                    0,
                    "一時的なエラーが発生しました。しばらくしてから再試行してください",
                );
            }
        }
        if state.current_season_id() != ctx.expected_season_id
            || state.map_generation.load(Ordering::Acquire) != ctx.expected_map_generation
        {
            return encode_action_result(
                STATUS_ERROR,
                AP_UNCHANGED,
                0,
                0,
                "盤面またはシーズンが更新されたため操作を中断しました",
            );
        }
    }

    // ロック取得後にフェーズが凍結等へ切り替わっていないか再検証する
    if let Err(frame) = ensure_active_phase(state, AP_UNCHANGED) {
        return frame;
    }

    let season_id = state.current_season_id();
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    let cost_cfg = state.current_cost_config();
    let rules_cfg = state.current_game_rules();

    // action_mutex 待ち中にアイドル期限を跨いだバッチ累積は、次の割引計算・失敗前に一度だけ精算する
    if let Some((batch_id, state_opt)) = batch_discount.as_mut() {
        if state_opt.as_ref().is_some_and(|s| {
            s.batch_id != *batch_id
                || s.user_id != uid
                || s.is_idle_expired(super::batch_log::BATCH_FLUSH_IDLE_TIMEOUT)
        }) {
            if let Some(ended) = state_opt.take() {
                paint::record_batch_discount_rounding_debt(state, &ended);
            }
        }
    }

    if matches!(msg.mode, ActionMode::Recolor) {
        let actor = match recolor_actor {
            Some((generation, actor)) if state.action_mutex.acquired_next(generation) => actor,
            _ => load_actor_faction_context(state, uid, season_id).await,
        };
        let actor = match actor {
            Ok(actor) => actor,
            Err(frame) => return frame,
        };
        if let Err(frame) = verify_expected_faction_after_lock(state, uid, msg, &actor, session_ctx)
        {
            return frame;
        }
        return recolor::execute_recolor_fast_path(
            actor,
            state,
            uid,
            msg,
            season_id,
            &cost_cfg,
            &rules_cfg,
            session_ctx,
            action_guard,
        )
        .await;
    }

    if matches!(msg.mode, ActionMode::Develop) {
        let actor = match load_actor_faction_context(state, uid, season_id).await {
            Ok(actor) => actor,
            Err(frame) => return frame,
        };
        if let Err(frame) = verify_expected_faction_after_lock(state, uid, msg, &actor, session_ctx)
        {
            return frame;
        }
        return develop::execute_develop_action(
            actor,
            state,
            uid,
            msg,
            season_id,
            &cost_cfg,
            &rules_cfg,
            session_ctx,
            action_guard,
        )
        .await;
    }

    paint::execute_paint_action(
        state,
        uid,
        msg,
        season_id,
        expected_map_gen,
        &cost_cfg,
        &rules_cfg,
        session_ctx,
        deferred_log,
        batch_segment_id,
        batch_discount,
        preview,
        action_guard,
    )
    .await
}

/// 変更確定と同じ SQLite トランザクション境界でセッションの有効性と本人一致を直接検証する（キャッシュ非経由）
pub(super) async fn verify_action_session_in_tx(
    conn: &mut sqlx::SqliteConnection,
    session_ctx: Option<ActionSessionContext<'_>>,
    uid: i64,
    current_ap_wire: u32,
) -> Result<(), Vec<u8>> {
    let Some(ctx) = session_ctx else {
        return Ok(());
    };
    if ctx.revoked_flag.load(Ordering::Acquire) {
        return Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "操作にはログインが必要です",
        ));
    }
    let row = sqlx::query_as::<_, (i64, String, Option<i64>)>(
        "SELECT user_id, created_at, expires_at_unix FROM sessions WHERE token = ?",
    )
    .bind(crate::auth::hash_session_token(ctx.session_token))
    .fetch_optional(conn)
    .await;
    match row {
        Ok(Some((resolved_uid, created_at, Some(stored_exp))))
            if resolved_uid == uid
                && crate::auth::effective_user_session_expiry(&created_at, stored_exp)
                    .is_some_and(|exp| exp > chrono::Utc::now().timestamp()) =>
        {
            Ok(())
        }
        Ok(_) => Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "操作にはログインが必要です",
        )),
        Err(e) => {
            tracing::warn!("操作確定境界のセッション検証でDB一時エラーが発生しました: {}", e);
            Err(encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "一時的なエラーが発生しました。しばらくしてから再試行してください",
            ))
        }
    }
}

/// 適用後のセルが中核ドットになるかを事前判定する
pub(super) fn predict_next_is_core(
    kind: ActionKind,
    prev: Cell,
    my_faction_id: u16,
    initial_core_remaining: bool,
) -> bool {
    let has_other_old_core =
        prev.old_core_faction != 0 && prev.old_core_faction != my_faction_id && prev.old_core_ttl() > 0;
    match kind {
        ActionKind::ClaimNeutral => {
            (prev.old_core_faction == my_faction_id && prev.old_core_ttl() > 0)
                || (!has_other_old_core && initial_core_remaining)
        }
        ActionKind::Reinforce | ActionKind::Recolor | ActionKind::Develop => prev.is_core(),
        ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore => {
            !prev.is_core() && prev.old_core_faction == my_faction_id && prev.old_core_ttl() > 0
        }
    }
}

/// 現在のフェーズが開催中であることを検証し、非開催時は拒否フレームを返す
pub(super) fn ensure_active_phase(state: &AppState, ap_wire: u32) -> Result<(), Vec<u8>> {
    match state.current_phase() {
        SeasonPhase::Active => Ok(()),
        SeasonPhase::Preparation => Err(encode_action_result(
            STATUS_ERROR,
            ap_wire,
            0,
            0,
            "準備フェーズ中はドットを塗れません",
        )),
        SeasonPhase::Frozen => Err(encode_action_result(
            STATUS_ERROR,
            ap_wire,
            0,
            0,
            "盤面が凍結されているため操作できません",
        )),
    }
}

pub(super) fn action_error_text(err: &ActionError, max_layers: u8) -> String {
    match err {
        ActionError::OutOfBounds => "盤面範囲外です".to_string(),
        ActionError::SeaTile => "海マスは塗れません".to_string(),
        ActionError::LayersDecreased => "層数が減りました。再見積もりしてください".to_string(),
        ActionError::ReinforceCostOverflow => "一括重ね塗りの消費APが上限を超えています".to_string(),
        ActionError::MaxLayersReached => format!("重ね塗りは最大{}層までです", max_layers),
        ActionError::NotOwnedForRecolor => "自勢力のマスのみ色変更できます".to_string(),
        ActionError::SameColor => "現在と同じ色です".to_string(),
        ActionError::EnemyRequiresAdjacency => {
            "他勢力のマスは補給の届く自勢力マスに隣接するか、中核とつながった港と同じ海域の沿岸でないと奪取できません"
                .to_string()
        }
        ActionError::TargetLayersReached(target) => format!("目標{}層に到達済みです", target),
        ActionError::NotOwnedForReinforce => "自勢力のマスではなくなりました".to_string(),
        ActionError::ExpectedOwnerChanged => "領有者が変わりました。再見積もりしてください".to_string(),
        ActionError::MaxDevelopmentReached => "開発度は上限に到達しています".to_string(),
        ActionError::NotOwnedForDevelop => "自勢力のマスのみ開発できます".to_string(),
        ActionError::TargetDevelopmentReached(target) => format!("目標開発度{}に到達済みです", target),
        ActionError::CoreRequiredForDevelop => "中核マスのみ開発できます".to_string(),
        ActionError::NeutralRequiresAdjacencyOrSupply => {
            "空き地は補給の届く自勢力マスに隣接するか、自勢力の中核とつながった港と同じ海域の沿岸のみ塗れます"
                .to_string()
        }
        ActionError::RequiresSupply => {
            "補給が届いていないため塗れません（中核からの陸路または発進港からの海上補給が必要です）"
                .to_string()
        }
    }
}

#[cfg(test)]
tokio::task_local! { pub(crate) static PREVIEW_GATE: std::sync::Arc<tokio::sync::Barrier>; }
#[cfg(test)]
tokio::task_local! { pub(crate) static PREVIEW_SCANS: std::cell::Cell<(usize, usize)>; }

#[cfg(test)]
tokio::task_local! { pub(crate) static PREWARM_READS: std::cell::Cell<usize>; }

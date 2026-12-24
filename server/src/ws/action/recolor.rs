use super::action_error_text;
use crate::board::{ActionMode, CostConfig, GameRulesConfig};
use crate::protocol::{
    encode_action_result, encode_cell_diff_batch, ClientActionMsg, STATUS_ERROR, STATUS_OK,
};
use crate::state::AppState;
use std::sync::atomic::Ordering;

/// ActionMode::Recolor は AP コスト 0・勢力領土数や戦争状態への影響なしのため、
/// SQLite の BEGIN IMMEDIATE と同期チャンク永続化を省略し、ダーティマークのみ付けて5秒定期フラッシュへ委譲する
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_recolor_fast_path(
    actor: super::ActorFactionContext,
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    season_id: i64,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    session_ctx: Option<super::ActionSessionContext<'_>>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
) -> Vec<u8> {
    let super::ActorFactionContext {
        current_ap_wire,
        username,
        my_faction_id,
        my_faction_i64,
        faction_color_id,
        can_recolor_eff,
        ..
    } = actor;
    if !can_recolor_eff {
        return encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            0,
            0,
            "所属勢力でマス色変更権限がありません",
        );
    }

    let eval = {
        let board = state.board.read();
        match board.evaluate_action_with_all(
            msg.x as usize,
            msg.y as usize,
            my_faction_id,
            ActionMode::Recolor,
            msg.color_id,
            cost_cfg,
            rules_cfg,
        ) {
            Ok(ev) => ev,
            Err(err) => {
                return encode_action_result(
                    STATUS_ERROR,
                    current_ap_wire,
                    0,
                    0,
                    &action_error_text(&err, rules_cfg.max_layers),
                );
            }
        }
    };

    // 盤面変更を確定する同じ境界で SQLite の有効セッション・本人一致を確認する（ログアウト等との競合防止）
    let mut session_tx = if session_ctx.is_some() {
        match crate::db::begin_immediate(&state.pool).await {
            Ok(mut tx) => {
                if let Err(frame) =
                    super::verify_action_session_in_tx(&mut tx, session_ctx, uid, current_ap_wire)
                        .await
                {
                    return frame;
                }
                if let Some(expected_fid) = msg.expected_faction_id {
                    match sqlx::query_scalar::<_, Option<i64>>(
                        "SELECT faction_id FROM users WHERE id = ?",
                    )
                    .bind(uid)
                    .fetch_optional(&mut *tx)
                    .await
                    {
                        Ok(current_fid) if current_fid.flatten() == Some(i64::from(expected_fid)) => {}
                        Ok(_) => {
                            return encode_action_result(
                                STATUS_ERROR,
                                current_ap_wire,
                                0,
                                0,
                                "所属勢力が変わりました。状態を確認してやり直してください",
                            );
                        }
                        Err(e) => {
                            tracing::warn!("色変更確定境界の所属勢力再確認に失敗しました: {}", e);
                            return encode_action_result(
                                STATUS_ERROR,
                                current_ap_wire,
                                0,
                                0,
                                "一時的なエラーが発生しました。しばらくしてから再試行してください",
                            );
                        }
                    }
                }
                Some(tx)
            }
            Err(e) => {
                tracing::warn!("色変更確定境界のセッション検証トランザクション開始に失敗しました: {}", e);
                return encode_action_result(
                    STATUS_ERROR,
                    current_ap_wire,
                    0,
                    0,
                    "一時的なエラーが発生しました。しばらくしてから再試行してください",
                );
            }
        }
    } else {
        None
    };

    // SQLite 書き込みロック取得後に現在時刻でフェーズを再確認し、凍結後の再着色確定を防ぐ
    if let Err(frame) = super::ensure_active_phase(state, current_ap_wire) {
        return frame;
    }

    let ((applied_cell, _), board_ver, chunk_id) = {
        let mut board = state.board.write();
        let res = board.apply_evaluated_action_with_rules(
            msg.x as usize,
            msg.y as usize,
            my_faction_id,
            faction_color_id,
            msg.color_id,
            eval,
            false,
            rules_cfg,
        );
        // チャンク保存は定期フラッシュ（5秒間隔）およびバックアップ前・シャットダウン時フラッシュへ委譲するため dirty_chunks はクリアしない
        let start_ver = state.bump_recolor_version();
        (res, start_ver, board.chunk_id(msg.x as usize, msg.y as usize))
    };
    drop(session_tx.take());

    // 荒らし追跡用の簡易監査ログ（同一ユーザー・同一勢力につき 60 秒クールダウンで勢力内限定記録）
    // バックアップ内の盤面色とログが食い違わないよう、即時 DB 書き込みせず
    // 定期保存や Tick の同一 SQLite トランザクションで盤面チャンクと同時に保存する。
    let cooldown_dur = std::time::Duration::from_secs(crate::state::RECOLOR_LOG_COOLDOWN_SECS);
    let should_record_recolor_log = {
        let now = std::time::Instant::now();
        match state.recolor_log_cooldown.entry((uid, my_faction_i64)) {
            dashmap::mapref::entry::Entry::Occupied(mut occ) => {
                if occ.get().elapsed() >= cooldown_dur {
                    occ.insert(now);
                    true
                } else {
                    false
                }
            }
            dashmap::mapref::entry::Entry::Vacant(vac) => {
                vac.insert(now);
                true
            }
        }
    };
    if should_record_recolor_log {
        let map_gen = state.map_generation.load(Ordering::Acquire);
        let mut pending = state.pending_recolor_logs.lock();
        if pending.len() >= crate::state::MAX_PENDING_RECOLOR_LOGS {
            pending.remove(0);
        }
        pending.push(crate::state::PendingRecolorLog {
            chunk_id,
            season_id,
            map_generation: map_gen,
            user_id: uid,
            username,
            faction_id: my_faction_i64,
            summary: format!("({},{}) 色変更", msg.x, msg.y),
        });
    }

    let diff = encode_cell_diff_batch(board_ver, &[(msg.x, msg.y, applied_cell)]);
    state.broadcast_diff_frame(diff);
    drop(action_guard);

    encode_action_result(STATUS_OK, current_ap_wire, 0, eval.cost, "")
}

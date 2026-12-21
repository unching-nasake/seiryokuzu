use super::action_error_text;
use crate::board::{cell_settlement_income, ActionMode, CostConfig, GameRulesConfig};
use crate::db::{insert_player_log, save_development_chunks_in_tx, PlayerLogInput};
use crate::protocol::{
    encode_action_result, encode_action_result_with_confirmation, encode_dev_diff_batch,
    encode_event_json, encode_wire_ap, ClientActionMsg, STATUS_ERROR, STATUS_OK,
};
use crate::state::AppState;
use sqlx::Row;

/// AP のみを消費して自勢力マスの開発度を +1 引き上げる。
/// 勢力ポイントは消費しない。
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_develop_action(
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
        current_ap,
        current_ap_wire,
        username,
        my_faction_id,
        my_faction_i64,
        ..
    } = actor;

    if let Err(frame) = super::ensure_active_phase(state, current_ap_wire) {
        return frame;
    }

    let (x, y) = (msg.x as usize, msg.y as usize);
    let (cost_ap, cur_dev, next_dev, income_delta, dev_cid, dev_blob) = {
        let board = state.board.read();
        if let Err(err) = board.evaluate_supported_with_condition(
            x,
            y,
            my_faction_id,
            ActionMode::Develop,
            0,
            cost_cfg,
            rules_cfg,
            &[my_faction_id],
            msg.condition,
        ) {
            return encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                &action_error_text(&err, rules_cfg.max_layers),
            );
        }
        let cell = board.cells[board.idx(x, y)];
        let cur_dev = board.development_at(x, y);
        let next_dev = cur_dev.saturating_add(1).min(rules_cfg.max_development);
        let cost_ap = cost_cfg.develop_ap_cost(cur_dev);
        if let Some(max_c) = msg.condition.and_then(|c| c.max_cost_ap) {
            if cost_ap > max_c {
                return encode_action_result(
                    STATUS_ERROR,
                    current_ap_wire,
                    my_faction_id,
                    cost_ap,
                    &format!("開発コストが変更されました（現在 {} AP）。やり直してください", cost_ap),
                );
            }
        }
        let income_delta = (cell_settlement_income(cell.is_core(), next_dev, rules_cfg.dev1_core_point_income)
            - cell_settlement_income(cell.is_core(), cur_dev, rules_cfg.dev1_core_point_income)) as i64;
        let dev_cid = board.chunk_id(x, y);
        let dev_blob = board.extract_development_chunk_bytes_with_override(dev_cid, x, y, next_dev);
        (cost_ap, cur_dev, next_dev, income_delta, dev_cid, dev_blob)
    };

    if current_ap < i64::from(cost_ap) {
        return encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            my_faction_id,
            cost_ap,
            &format!(
                "APが不足しています（必要: {} AP / 保有: {} AP）",
                cost_ap, current_ap
            ),
        );
    }

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("開発アクションTX開始に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "一時的なエラーが発生しました。しばらくしてから再試行してください",
            );
        }
    };

    if let Err(frame) =
        super::verify_action_session_in_tx(&mut tx, session_ctx, uid, current_ap_wire).await
    {
        return frame;
    }

    let row = match sqlx::query("SELECT ap, faction_id FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "ユーザー情報が見つかりません",
            );
        }
        Err(e) => {
            tracing::error!("開発アクションユーザー情報再確認に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "一時的なエラーが発生しました。しばらくしてから再試行してください",
            );
        }
    };
    let db_ap: i64 = row.get("ap");
    let db_ap_wire = encode_wire_ap(db_ap);
    let db_fid: i64 = row.get("faction_id");
    if db_fid != my_faction_i64 {
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            0,
            0,
            "所属勢力が変わりました。状態を確認してやり直してください",
        );
    }
    if let Err(frame) = super::ensure_active_phase(state, db_ap_wire) {
        return frame;
    }
    if db_ap < i64::from(cost_ap) {
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            my_faction_id,
            cost_ap,
            &format!(
                "APが不足しています（必要: {} AP / 保有: {} AP）",
                cost_ap, db_ap
            ),
        );
    }

    let new_ap = db_ap - i64::from(cost_ap);
    if let Err(e) = sqlx::query("UPDATE users SET ap = ? WHERE id = ?")
        .bind(new_ap)
        .bind(uid)
        .execute(&mut *tx)
        .await
    {
        tracing::error!("開発アクションAP減算に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if income_delta != 0 {
        if let Err(e) = sqlx::query(
            "UPDATE factions SET points_per_tick = MAX(0, points_per_tick + ?) WHERE id = ? AND season_id = ?",
        )
        .bind(income_delta)
        .bind(my_faction_i64)
        .bind(season_id)
        .execute(&mut *tx)
        .await
        {
            tracing::error!("開発アクション産出量更新に失敗しました: {}", e);
            return encode_action_result(
                STATUS_ERROR,
                db_ap_wire,
                0,
                0,
                "サーバー内部エラーが発生しました",
            );
        }
    }
    if let Err(e) = save_development_chunks_in_tx(&mut tx, season_id, &[(dev_cid, dev_blob)]).await
    {
        tracing::error!("開発アクション開発度チャンク保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    let summary = format!(
        "({}, {}) の開発度を {} → {} へ上げた ({} AP)",
        msg.x, msg.y, cur_dev, next_dev, cost_ap
    );
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &username, my_faction_i64, "territory", &summary),
    )
    .await
    {
        tracing::error!("開発アクション行動ログ保存に失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }
    if let Err(e) = tx.commit().await {
        tracing::error!("開発アクションTXコミットに失敗しました: {}", e);
        return encode_action_result(
            STATUS_ERROR,
            db_ap_wire,
            0,
            0,
            "サーバー内部エラーが発生しました",
        );
    }

    let dev_ver = {
        let mut board = state.board.write();
        board.set_development_in_place(x, y, next_dev);
        board.clear_development_chunk_dirty_ids(&[dev_cid]);
        state.bump_dev_version()
    };
    state.clear_dev_snapshot_cache();
    state.invalidate_factions_only_cache();

    state.broadcast_diff_frame(encode_dev_diff_batch(dev_ver, &[(msg.x, msg.y, next_dev)]));
    let points_ev = serde_json::json!({
        "type": "faction_points_updated",
        "faction_id": my_faction_id,
    });
    state.broadcast_event_frame(encode_event_json(&points_ev.to_string()));

    let ap_version = state.next_user_ap_version(uid);
    drop(action_guard);

    encode_action_result_with_confirmation(
        STATUS_OK,
        encode_wire_ap(new_ap),
        0,
        cost_ap,
        "",
        ap_version,
        dev_ver,
        my_faction_id,
        next_dev,
    )
}

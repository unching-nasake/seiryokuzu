use super::{internal_error, PreparedPaintPlan};
use super::super::commit::PaintCommitContext;
use super::super::{predict_next_is_core, ActorFactionContext, DeferredTerritoryLog};
use crate::board::{ActionKind, EvaluatedAction, GameRulesConfig};
use crate::db::{
    begin_immediate, increment_war_captures_in_tx, insert_player_log, PlayerLogInput,
};
use crate::protocol::{encode_action_result, ClientActionMsg, STATUS_ERROR, STATUS_WAR_CONFIRM};
use crate::state::{AppState, CORE_ATTACK_ALERT_COOLDOWN_SECS};
use sqlx::{Sqlite, Transaction};

/// 全事前チェック通過後に BEGIN IMMEDIATE を取得し、AP・初期中核・外交・統計・ログ・通知宛先を TX 内で確定する
#[allow(clippy::too_many_arguments)]
pub(super) async fn apply_paint_in_tx<'a>(
    state: &'a AppState,
    uid: i64,
    msg: ClientActionMsg,
    season_id: i64,
    expected_map_gen: u64,
    rules_cfg: &'a GameRulesConfig,
    session_ctx: Option<super::super::ActionSessionContext<'_>>,
    is_batch_deferred_log: bool,
    batch_id: u32,
    batch_segment_id: Option<String>,
    plan: PreparedPaintPlan,
) -> Result<PaintCommitContext<'a>, Vec<u8>> {
    let PreparedPaintPlan {
        actor,
        eval,
        prev_cell,
        will_consume_initial_core,
        linked_core_promotions,
        defender_extinct_reason,
        defender_ports_unchanged,
        newly_declared_war,
        extinction_payloads,
    } = plan;
    let defender_extinct = defender_extinct_reason.is_some();
    let cost_i64 = eval.cost as i64;
    let current_ap_wire = actor.current_ap_wire;

    // 8. 全事前チェック通過後にのみ BEGIN IMMEDIATE を取得し、同一 TX 境界でセッション検証と AP 消費を行う
    let mut tx = begin_immediate(&state.pool).await.map_err(|e| {
        tracing::error!("トランザクション開始に失敗しました: {}", e);
        internal_error(current_ap_wire)
    })?;

    // キャッシュ非経由で有効セッションと本人一致を確認する（0 AP 操作も例外にしない）
    super::super::verify_action_session_in_tx(&mut tx, session_ctx, uid, current_ap_wire).await?;

    // SQLite 書き込みロック取得後に現在時刻でフェーズを再確認し、凍結後の確定を防ぐ
    super::super::ensure_active_phase(state, current_ap_wire)?;

    // 包囲割引と端数繰り越しを精算した実請求額で判定する。0 AP も有効な上限。
    if msg.condition.and_then(|c| c.max_cost_ap).is_some_and(|max| eval.cost > max) {
        return Err(encode_action_result(
            STATUS_ERROR,
            current_ap_wire,
            eval.target_faction,
            eval.cost,
            "消費APが見積もりを超えました。再見積もりしてください",
        ));
    }
    // 排他トランザクション内で、開戦確認時に提示した即時交戦先・不可侵満了待ち勢力集合の版を照合する。
    // 不一致なら交戦・待機・AP・盤面・設立保護を変更せず再確認を求める。
    if let Some(target_fid) = newly_declared_war {
        let Some(expected_scope) = msg.confirm_war.and_then(|wc| wc.war_scope_version) else {
            return Err(encode_action_result(
                STATUS_ERROR, current_ap_wire, target_fid, eval.cost,
                "参戦範囲を確認するためページを再読み込みしてください",
            ));
        };
        let (imm, wait) = crate::db::wars::preview_declare_opponents(
            &mut tx,
            season_id,
            actor.my_faction_i64,
            i64::from(target_fid),
        )
        .await
        .map_err(|e| {
            tracing::error!("開戦対象集合の確認に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
        let actual_scope = crate::db::wars::compute_war_scope_version(&imm, &wait);
        if actual_scope != expected_scope {
            return Err(encode_action_result(
                STATUS_WAR_CONFIRM,
                current_ap_wire,
                target_fid,
                eval.cost,
                "開戦対象となる勢力の構成が変わりました。再確認してください",
            ));
        }
    }
    // 期待所属または開戦確認付きの操作では、確定TX内で現在の所属勢力と承認AP上限を再確認する
    if let Some(war_confirm) = msg.confirm_war {
        let Some(max_cost_ap) = war_confirm.max_cost_ap else {
            return Err(encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                eval.target_faction,
                eval.cost,
                "開戦確認にはページを再読み込みしてください",
            ));
        };
        if eval.cost > max_cost_ap {
            return Err(encode_action_result(
                STATUS_WAR_CONFIRM,
                current_ap_wire,
                eval.target_faction,
                eval.cost,
                &format!(
                    "消費APが変更されました（必要: {} AP）。新しい消費APで再確認してください",
                    eval.cost
                ),
            ));
        }
    }
    let expected_actor = msg
        .expected_faction_id
        .or_else(|| msg.confirm_war.map(|wc| wc.actor_faction));
    if let Some(expected_fid) = expected_actor {
        let current_fid: Option<Option<i64>> =
            sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
                .bind(uid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| {
                    tracing::error!("所属勢力再確認に失敗しました: {}", e);
                    internal_error(current_ap_wire)
                })?;
        if current_fid.flatten() != Some(i64::from(expected_fid)) {
            let err_msg = if msg.confirm_war.is_some() {
                "所属勢力が変わりました。再確認してください"
            } else {
                "所属勢力が変わりました。状態を確認してやり直してください"
            };
            return Err(encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                if msg.confirm_war.is_some() { eval.target_faction } else { 0 },
                if msg.confirm_war.is_some() { eval.cost } else { 0 },
                err_msg,
            ));
        }
    }

    let new_ap = if cost_i64 == 0 {
        actor.current_ap
    } else {
        let res = sqlx::query("UPDATE users SET ap = ap - ? WHERE id = ? AND ap >= ?")
            .bind(cost_i64)
            .bind(uid)
            .bind(cost_i64)
            .execute(&mut *tx)
            .await
            .map_err(|e| {
                tracing::error!("AP更新に失敗しました: {}", e);
                internal_error(current_ap_wire)
            })?;
        if res.rows_affected() != 1 {
            return Err(encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "APが不足しています",
            ));
        }
        actor.current_ap - cost_i64
    };

    // 9. 初期中核・領土統計・外交・行動ログをトランザクション内で更新し、全エラーを検証する
    let initial_core_consume_count: u32 =
        u32::from(will_consume_initial_core) + linked_core_promotions.len() as u32;
    if initial_core_consume_count > 0 {
        let consume_i64 = initial_core_consume_count as i64;
        let res = sqlx::query(
            "UPDATE factions SET initial_core_used = initial_core_used + ? WHERE id = ? AND initial_core_used + ? <= ?",
        )
        .bind(consume_i64)
        .bind(actor.my_faction_i64)
        .bind(consume_i64)
        .bind(rules_cfg.initial_core_quota as i64)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            tracing::error!("初期中核更新に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
        if res.rows_affected() != 1 {
            return Err(encode_action_result(
                STATUS_ERROR,
                current_ap_wire,
                0,
                0,
                "初期中核枠の上限に達しています",
            ));
        }
    }

    // ログ文言や core_count 増減のため、適用後のセル状態を事前算出する
    let next_layers_preview = eval.reinforce_target
        .unwrap_or_else(|| prev_cell.layers.saturating_add(1).min(rules_cfg.max_layers));
    let next_is_core_preview = predict_next_is_core(
        eval.kind,
        prev_cell,
        actor.my_faction_id,
        will_consume_initial_core,
    );

    // 相手領土の奪取・開戦通知向けに相手勢力名を事前取得する
    let prev_faction_name: Option<String> =
        if prev_cell.faction_id != 0 && prev_cell.faction_id != actor.my_faction_id {
            let opt = sqlx::query_scalar::<_, String>(
                "SELECT name FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(prev_cell.faction_id as i64)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| {
                tracing::error!("相手勢力名の取得に失敗しました: {}", e);
                internal_error(current_ap_wire)
            })?;
            Some(opt.unwrap_or_else(|| format!("勢力#{}", prev_cell.faction_id)))
        } else {
            None
        };

    let declaration = if let Some(target_fid) = newly_declared_war {
        Some(
            record_war_declaration_in_tx(
                &mut tx,
                season_id,
                uid,
                &actor,
                target_fid,
                prev_faction_name.as_deref(),
                i64::from(state.current_tick_number()),
            )
            .await?,
        )
    } else {
        None
    };

    let is_enemy_capture = matches!(
        eval.kind,
        ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore
    );
    if is_enemy_capture
        && prev_cell.faction_id != 0
        && prev_cell.faction_id != actor.my_faction_id
    {
        increment_war_captures_in_tx(
            &mut tx,
            season_id,
            actor.my_faction_id,
            prev_cell.faction_id,
            1,
        )
        .await
        .map_err(|e| {
            tracing::error!("戦争奪取数の更新に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
    }

    let mut self_protection_broken = false;
    if is_enemy_capture && actor.my_protection_remaining_ticks > 0 {
        let res = sqlx::query(
            "UPDATE factions SET protection_remaining_ticks = 0 WHERE id = ? AND protection_remaining_ticks > 0",
        )
        .bind(actor.my_faction_i64)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            tracing::error!("保護期間解除更新に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
        if res.rows_affected() > 0 || newly_declared_war.is_some() {
            self_protection_broken = true;
            insert_player_log(
                &mut *tx,
                PlayerLogInput::new(
                    season_id,
                    uid,
                    &actor.username,
                    actor.my_faction_i64,
                    "faction",
                    &format!(
                        "「{}」保護解除（開戦）",
                        actor.faction_name
                    ),
                ),
            )
            .await
            .map_err(|e| {
                tracing::error!("保護期間解除ログ保存に失敗しました: {}", e);
                internal_error(current_ap_wire)
            })?;
        }
    }

    let mut pending_deferred = record_action_log_or_build_deferred(
        &mut tx,
        season_id,
        expected_map_gen,
        uid,
        &actor,
        msg,
        eval,
        next_layers_preview,
        prev_cell.faction_id,
        prev_faction_name.as_deref(),
        defender_extinct,
        is_batch_deferred_log,
        batch_id,
        batch_segment_id,
    )
    .await?;

    let terr_delta_self: i64 = if prev_cell.faction_id != actor.my_faction_id {
        1
    } else {
        0
    };
    let core_delta_self: i64 = match (
        prev_cell.faction_id == actor.my_faction_id && prev_cell.is_core(),
        next_is_core_preview,
    ) {
        (false, true) => 1,
        (true, false) => -1,
        _ => 0,
    } + linked_core_promotions.len() as i64;
    if terr_delta_self != 0 || core_delta_self != 0 {
        sqlx::query(
            "UPDATE factions SET territory_count = MAX(0, territory_count + ?), core_count = MAX(0, core_count + ?), ever_had_territory = CASE WHEN ? > 0 THEN 1 ELSE ever_had_territory END WHERE id = ?",
        )
        .bind(terr_delta_self)
        .bind(core_delta_self)
        .bind(terr_delta_self)
        .bind(actor.my_faction_i64)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            tracing::error!("自勢力統計の更新に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
    }

    // 9.4 滅亡勢力・開戦通知の Web Push 送信先を解散前に収集（dissolve_faction_in_tx より前に必須）
    let (declared_war_id, newly_declared_war_defender_name, protection_broken_faction_ids) =
        match declaration {
            Some((name, war, broken)) => (Some(war), Some(name), broken),
            None => (None, None, Vec::new()),
        };
    let (extinct_member_uids, mut war_push_recipients) =
        collect_pre_dissolution_recipients_in_tx(
            &mut tx,
            uid,
            actor.my_faction_i64,
            prev_cell.faction_id,
            defender_extinct,
            newly_declared_war.zip(declared_war_id),
        )
        .await.map_err(|e| {
            tracing::error!("滅亡・開戦通知先取得失敗: {e}");
            internal_error(current_ap_wire)
        })?;

    let point_unit = state.current_point_unit();
    let extinction_loot = if prev_cell.faction_id != 0 && prev_cell.faction_id != actor.my_faction_id {
        apply_defender_outcome_in_tx(
            &mut tx,
            season_id,
            &actor,
            prev_cell.faction_id,
            prev_cell.is_core(),
            prev_faction_name.as_deref(),
            defender_extinct_reason,
            i64::from(state.current_tick_number()),
            &point_unit,
        )
        .await?
    } else {
        0
    };

    // 初撃で相手勢力が滅亡した結果、参加対象の戦役が消滅していれば同盟向け参戦案内を抑止する
    let declared_war_campaign_active = if let Some(war_id) = declared_war_id {
        let exists = !defender_extinct ||
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM campaigns WHERE id = ?)")
                .bind(war_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| internal_error(current_ap_wire))?;
        if exists {
            // 招待名簿と、現時点で即時参戦できる相手の有無は別に扱う。
            for group in [1, 4] {
                let allies = if group == 1 {
                    &mut war_push_recipients.attacker_allies
                } else {
                    &mut war_push_recipients.defender_suzerain_allies
                };
                let mut eligible = Vec::new();
                for &fid in allies.iter() {
                    if crate::db::wars::has_invitation(&mut *tx, season_id, fid, Some(war_id), None)
                        .await.map_err(|_| internal_error(current_ap_wire))?
                        && !crate::db::wars::preview_join_opponents(&mut tx, season_id, war_id, fid)
                            .await.map_err(|_| internal_error(current_ap_wire))?.0.is_empty()
                    {
                        eligible.push(fid);
                    }
                }
                if eligible.len() != allies.len() {
                    if !defender_extinct {
                        war_push_recipients.unavailable_allies.extend(
                            allies.iter().filter(|id| !eligible.contains(id)).copied(),
                        );
                    }
                    allies.retain(|id| eligible.contains(id));
                    war_push_recipients.users[group] = sqlx::query_scalar(
                        "SELECT user_id FROM faction_members WHERE faction_id IN (SELECT value FROM json_each(?))")
                        .bind(serde_json::json!(eligible).to_string()).fetch_all(&mut *tx)
                        .await.map_err(|_| internal_error(current_ap_wire))?;
                }
            }
            if !war_push_recipients.unavailable_allies.is_empty() {
                war_push_recipients.users[5] = sqlx::query_scalar(
                    "SELECT user_id FROM faction_members WHERE faction_id IN (SELECT value FROM json_each(?))")
                    .bind(serde_json::json!(war_push_recipients.unavailable_allies).to_string())
                    .fetch_all(&mut *tx).await.map_err(|_| internal_error(current_ap_wire))?;
            }
        } else {
            // 当事者の開戦通知だけを残す。宗主国・任意参加国を含む参戦案内は全経路で抑止。
            let parties = std::mem::take(&mut war_push_recipients.users[0]);
            war_push_recipients = Default::default();
            war_push_recipients.users[0] = parties;
        }
        exists
    } else {
        true
    };

    // 9.5 敵領土奪取時の被害勢力メンバー向け侵略アラート送信先を更新確定TX内で収集（滅亡時は滅亡通知へ一本化、バッチ時は受信者IDを保持して flush 時に集約通知）
    let core_attack_recipients: Vec<i64> = if !defender_extinct
        && is_enemy_capture
        && prev_cell.faction_id != 0
        && prev_cell.faction_id != actor.my_faction_id
    {
        // 配信済みでも履歴の保存失敗で DB 枠だけが空いていれば、現時点の名簿で再試行する。
        let key = (prev_cell.faction_id, actor.my_faction_id);
        let cooldown = std::time::Duration::from_secs(CORE_ATTACK_ALERT_COOLDOWN_SECS);
        let skip_for_cooldown = !is_batch_deferred_log
            && state.core_attack_alert_cooldown.get(&key).is_some_and(|t| t.elapsed() < cooldown)
            && state.core_attack_db_notify_cooldown.get(&key).is_some_and(|t| t.elapsed() < cooldown);
        if skip_for_cooldown {
            Vec::new()
        } else {
            let uids = match sqlx::query_scalar::<_, i64>(
                "SELECT user_id FROM faction_members WHERE faction_id = ?",
            )
            .bind(prev_cell.faction_id as i64)
            .fetch_all(&mut *tx)
            .await
            {
                Ok(uids) => uids,
                Err(e) => {
                    tracing::error!("領土侵略通知先の取得に失敗しました: {}", e);
                    Vec::new()
                }
            };
            if is_batch_deferred_log {
                if let Some(deferred) = pending_deferred.as_mut() {
                    deferred.defender_recipients = uids;
                }
                Vec::new()
            } else {
                uids
            }
        }
    } else {
        Vec::new()
    };

    // 9.6 一括塗りの集約前レコードを盤面・AP 更新と同じ TX で永続化し、再起動時のログ欠損を防ぐ
    if let Some(deferred) = pending_deferred.as_mut() {
        let key = crate::ws::batch_log::persist_pending_batch_log_in_tx(&mut tx, deferred)
            .await
            .map_err(|e| {
                tracing::error!("一括塗り集約前ログの永続化に失敗しました: {}", e);
                internal_error(current_ap_wire)
            })?;
        deferred.pending_key = Some(key);
    }

    Ok(PaintCommitContext {
        state,
        tx,
        msg,
        season_id,
        expected_map_gen,
        rules_cfg,
        uid,
        username: actor.username,
        my_faction_id: actor.my_faction_id,
        faction_name: actor.faction_name,
        faction_color_id: actor.faction_color_id,
        current_ap_wire,
        new_ap,
        eval,
        prev_cell,
        defender_ports_unchanged,
        will_consume_initial_core,
        linked_core_promotions,
        initial_core_consume_count,
        terr_delta_self,
        core_delta_self,
        prev_faction_name,
        defender_extinct_reason,
        extinction_payloads,
        newly_declared_war,
        protection_broken_faction_ids,
        newly_declared_war_defender_name,
        self_protection_broken,
        extinct_member_uids,
        war_push_recipients,
        declared_war_campaign_active,
        core_attack_recipients,
        pending_deferred,
        extinction_loot,
    })
}

/// 宣戦布告の DB 登録・停戦提案の削除・外交ログ記録を行う
async fn record_war_declaration_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    season_id: i64,
    uid: i64,
    actor: &ActorFactionContext,
    target_fid: u16,
    prev_faction_name: Option<&str>,
    tick_number: i64,
) -> Result<(String, i64, Vec<i64>), Vec<u8>> {
    let now = crate::db::now_rfc3339();
    let (war, broken) = crate::db::wars::declare_with_protection_changes(tx,season_id,actor.my_faction_i64,i64::from(target_fid),&now,tick_number)
    .await
    .map_err(|e| {
        tracing::error!("戦争状態の登録に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;

    let defender_name = prev_faction_name
        .map(str::to_string)
        .unwrap_or_else(|| format!("勢力#{}", target_fid));

    sqlx::query(
        "DELETE FROM ceasefire_proposals WHERE season_id = ? AND ((from_faction_id = ? AND to_faction_id = ?) OR (from_faction_id = ? AND to_faction_id = ?))",
    )
    .bind(season_id)
    .bind(actor.my_faction_i64)
    .bind(target_fid as i64)
    .bind(target_fid as i64)
    .bind(actor.my_faction_i64)
    .execute(&mut **tx)
    .await
    .map_err(|e| {
        tracing::error!("停戦提案の削除に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;

    let suzerain_name: Option<String> = sqlx::query_scalar(
        "SELECT f.name FROM protectorates p
         JOIN factions f ON f.season_id = p.season_id AND f.id = p.suzerain_faction_id
         WHERE p.season_id = ? AND p.protectorate_faction_id = ?",
    )
    .bind(season_id)
    .bind(target_fid as i64)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| {
        tracing::error!("宗主国名取得に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;
    let log_summary = match suzerain_name {
        Some(ref suz) => format!("保護国「{}」（宗主:「{}」）へ宣戦布告", defender_name, suz),
        None => format!("「{}」へ宣戦布告", defender_name),
    };

    insert_player_log(
        &mut **tx,
        PlayerLogInput::new(
            season_id,
            uid,
            &actor.username,
            actor.my_faction_i64,
            "diplomacy",
            &log_summary,
        )
        .with_target(target_fid as i64),
    )
    .await
    .map_err(|e| {
        tracing::error!("外交ログ保存に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;

    Ok((defender_name, war, broken))
}

/// 行動ログを即時保存するか、バッチ時は遅延集約ログを構築して返す
#[allow(clippy::too_many_arguments)]
async fn record_action_log_or_build_deferred(
    tx: &mut Transaction<'_, Sqlite>,
    season_id: i64,
    expected_map_gen: u64,
    uid: i64,
    actor: &ActorFactionContext,
    msg: ClientActionMsg,
    eval: EvaluatedAction,
    next_layers_preview: u8,
    prev_faction_id: u16,
    prev_faction_name: Option<&str>,
    defender_extinct: bool,
    is_batch_deferred_log: bool,
    batch_id: u32,
    batch_segment_id: Option<String>,
) -> Result<Option<DeferredTerritoryLog>, Vec<u8>> {
    // Recolor はコスト0のため DB 肥大化とログフラッディング防止のため行動ログ記録を省略する
    let action_desc_opt = match eval.kind {
        ActionKind::ClaimNeutral => Some(format!(
            "({},{}) 空き地 (-{} AP)",
            msg.x, msg.y, eval.cost
        )),
        ActionKind::Reinforce => Some(format!(
            "({},{}) 重ね塗り {}層 (-{} AP)",
            msg.x, msg.y, next_layers_preview, eval.cost
        )),
        ActionKind::Recolor | ActionKind::Develop => None,
        ActionKind::CaptureEnemyNormal => {
            let target_name = prev_faction_name.unwrap_or("相手");
            Some(format!(
                "({},{}) 「{}」領土奪取 (-{} AP)",
                msg.x, msg.y, target_name, eval.cost
            ))
        }
        ActionKind::CaptureEnemyCore => {
            let target_name = prev_faction_name.unwrap_or("相手");
            Some(format!(
                "({},{}) 「{}」中核奪取 (-{} AP)",
                msg.x, msg.y, target_name, eval.cost
            ))
        }
    };
    let Some(action_desc) = action_desc_opt else {
        return Ok(None);
    };

    let target_fid_for_log = match eval.kind {
        ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore => prev_faction_id as i64,
        _ => 0,
    };
    if is_batch_deferred_log {
        return Ok(Some(DeferredTerritoryLog {
            actor_faction_id: Some(actor.actor_faction_id),
            batch_id,
            segment_id: batch_segment_id
                .unwrap_or_else(crate::ws::batch_log::next_batch_segment_id),
            season_id,
            map_generation: expected_map_gen,
            user_id: uid,
            username: actor.username.clone(),
            faction_id: actor.my_faction_i64,
            faction_name: actor.faction_name.clone(),
            x: msg.x,
            y: msg.y,
            kind: eval.kind,
            cost: eval.cost as u32,
            target_faction_id: target_fid_for_log,
            target_faction_name: prev_faction_name.map(str::to_string),
            defender_extinct,
            defender_recipients: Vec::new(),
            single_summary: action_desc,
            pending_key: None,
        }));
    }

    let log_category = if matches!(
        eval.kind,
        ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore
    ) {
        "war"
    } else {
        "territory"
    };
    insert_player_log(
        &mut **tx,
        PlayerLogInput::new(
            season_id,
            uid,
            &actor.username,
            actor.my_faction_i64,
            log_category,
            &action_desc,
        )
        .with_target(target_fid_for_log),
    )
    .await
    .map_err(|e| {
        tracing::error!("行動ログ保存に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;
    Ok(None)
}

/// 解散後は名簿を復元できないため、宛先取得に失敗した場合も操作を中止する。
async fn collect_pre_dissolution_recipients_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    uid: i64,
    my_faction_i64: i64,
    prev_faction_id: u16,
    defender_extinct: bool,
    declaration: Option<(u16, i64)>,
) -> Result<(Vec<i64>, crate::db::wars::DeclarationRecipients), sqlx::Error> {
    let extinct_member_uids = if defender_extinct && prev_faction_id != 0 {
        sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id = ?")
            .bind(i64::from(prev_faction_id))
            .fetch_all(&mut **tx)
            .await?
    } else {
        Vec::new()
    };
    let recipients = if let Some((target_fid, war)) = declaration {
        crate::db::wars::declaration_recipients(
            tx, war, uid, my_faction_i64, i64::from(target_fid),
        ).await?
    } else {
        Default::default()
    };
    Ok((extinct_member_uids, recipients))
}

/// 相手勢力の滅亡解散＋システムログ、または領土・中核統計の減算を TX 内で反映する
async fn apply_defender_outcome_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    season_id: i64,
    actor: &ActorFactionContext,
    prev_faction_id: u16,
    prev_is_core: bool,
    prev_faction_name: Option<&str>,
    defender_extinct_reason: Option<&'static str>,
    tick_number: i64,
    point_unit: &str,
) -> Result<i64, Vec<u8>> {
    if let Some(reason) = defender_extinct_reason {
        let victim_points: i64 = sqlx::query_scalar(
            "SELECT points FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(prev_faction_id as i64)
        .bind(season_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| {
            tracing::error!("滅亡勢力のポイント取得に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?
        .unwrap_or(0);
        let loot = crate::board::extinction_point_loot(victim_points);

        crate::db::dissolve_faction_in_tx_at_tick(tx, season_id, prev_faction_id as i64, tick_number)
            .await
            .map_err(|e| {
                tracing::error!("滅亡勢力の解散処理に失敗しました: {}", e);
                internal_error(actor.current_ap_wire)
            })?;
        let defender_name = prev_faction_name.unwrap_or("相手");
        let extinct_summary = crate::db::format_faction_extinction_summary(
            defender_name,
            Some(&actor.faction_name),
            reason,
        );
        insert_player_log(
            &mut **tx,
            PlayerLogInput::new(
                season_id,
                0,
                "システム",
                prev_faction_id as i64,
                "faction",
                &extinct_summary,
            )
            .with_target(actor.my_faction_i64),
        )
        .await
        .map_err(|e| {
            tracing::error!("滅亡ログ保存に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?;
        if loot > 0 && actor.my_faction_i64 > 0 {
            sqlx::query(
                "UPDATE factions SET points = CASE WHEN points >= 9223372036854775807 - ? THEN 9223372036854775807 ELSE points + ? END WHERE id = ? AND season_id = ? AND is_extinct = 0",
            )
            .bind(loot)
            .bind(loot)
            .bind(actor.my_faction_i64)
            .bind(season_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| {
                tracing::error!("滅亡報酬ポイント加算に失敗しました: {}", e);
                internal_error(actor.current_ap_wire)
            })?;
            let loot_summary = format!(
                "滅亡報酬：「{}」が「{}」から {}{} 獲得",
                actor.faction_name, defender_name, loot, point_unit
            );
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    actor.my_faction_i64,
                    "faction",
                    &loot_summary,
                )
                .with_target(prev_faction_id as i64),
            )
            .await
            .map_err(|e| {
                tracing::error!("滅亡報酬ログ保存に失敗しました: {}", e);
                internal_error(actor.current_ap_wire)
            })?;
        }
        // ライブ通知 (destroyed_by_faction_id = my_faction_id) と揃え、同盟支援時も領土帰属先を記録する
        let attacker_opt = (actor.my_faction_i64 > 0).then_some(actor.my_faction_i64);
        let mut tl_payload = serde_json::json!({
            "faction_id": prev_faction_id as i64,
            "reason": reason,
        });
        if let Some(attacker_id) = attacker_opt {
            tl_payload["attacker_id"] = serde_json::json!(attacker_id);
        }
        crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
            &mut **tx,
            season_id,
            tick_number,
            "faction_extinct",
            Some(prev_faction_id as i64),
            attacker_opt,
            &tl_payload,
            &crate::db::now_rfc3339(),
        )
        .await
        .map_err(|e| {
            tracing::error!("タイムラプス滅亡イベント記録に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?;
        Ok(loot)
    } else {
        let prev_core_loss: i64 = if prev_is_core { 1 } else { 0 };
        sqlx::query(
            "UPDATE factions SET territory_count = MAX(0, territory_count - 1), core_count = MAX(0, core_count - ?) WHERE id = ?",
        )
        .bind(prev_core_loss)
        .bind(prev_faction_id as i64)
        .execute(&mut **tx)
        .await
        .map_err(|e| {
            tracing::error!("相手勢力統計の更新に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?;
        Ok(0)
    }
}

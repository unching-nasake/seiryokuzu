pub(super) mod discount;
mod tx;

pub(crate) use discount::{
    encode_batch_discount_debt_updated_event_from_snapshot,
    peek_batch_discount_rounding_debt_snapshot, record_batch_discount_rounding_debt,
};
#[cfg(test)]
pub(crate) use discount::peek_batch_discount_rounding_debt_with_ttl_ms;

use super::commit::{
    commit_extinction_action, commit_standard_action, precompute_extinction_payloads,
    PrecomputedExtinctionPayloads,
};
use super::{
    action_error_text, ActorFactionContext, BatchEncirclementDiscountState, DeferredTerritoryLog,
};
use crate::board::{ActionKind, ActionMode, Cell, CostConfig, EvaluatedAction, GameRulesConfig};
use crate::db::war_pair;
use crate::protocol::{
    encode_action_result, ClientActionMsg, WarConfirm, STATUS_ERROR, STATUS_WAR_CONFIRM,
};
use crate::state::AppState;

/// 盤面読取ロック内で確定したアクション評価結果
struct BoardPaintEvaluation {
    eval: EvaluatedAction,
    prev_cell: Cell,
    will_consume_initial_core: bool,
    linked_core_promotions: Vec<(u16, u16, Cell)>,
    deferred_quota: u32,
    defender_extinct_reason: Option<&'static str>,
    pre_enc_ticks: u8,
}

/// BEGIN IMMEDIATE 前の読み取り専用検証・割引計算・滅亡事前計算を完了した実行計画
pub(super) struct PreparedPaintPlan {
    pub(super) actor: ActorFactionContext,
    pub(super) eval: EvaluatedAction,
    pub(super) prev_cell: Cell,
    pub(super) will_consume_initial_core: bool,
    pub(super) linked_core_promotions: Vec<(u16, u16, Cell)>,
    pub(super) defender_extinct_reason: Option<&'static str>,
    pub(super) defender_ports_unchanged: bool,
    pub(super) newly_declared_war: Option<u16>,
    pub(super) extinction_payloads: Option<PrecomputedExtinctionPayloads>,
}

/// サーバー内部エラー応答フレームを生成する共通ヘルパ
pub(super) fn internal_error(current_ap_wire: u32) -> Vec<u8> {
    encode_action_result(
        STATUS_ERROR,
        current_ap_wire,
        0,
        0,
        "サーバー内部エラーが発生しました",
    )
}

/// 通常塗り・重ね塗り・色指定塗り・敵領土奪取の DB トランザクション実行とコミット委譲
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_paint_action(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    season_id: i64,
    expected_map_gen: u64,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    session_ctx: Option<super::ActionSessionContext<'_>>,
    deferred_log: Option<&mut Option<DeferredTerritoryLog>>,
    batch_segment_id: Option<String>,
    mut batch_discount: Option<(u32, &mut Option<BatchEncirclementDiscountState>)>,
    preview: Option<discount::EncirclementPreview>,
    action_guard: tokio::sync::MutexGuard<'_, ()>,
) -> Vec<u8> {
    let (plan, pending_batch_discount_update) = match prepare_paint_plan(
        state,
        uid,
        msg,
        season_id,
        expected_map_gen,
        cost_cfg,
        rules_cfg,
        session_ctx,
        batch_discount
            .as_mut()
            .map(|(bid, st)| (*bid, &mut **st)),
        preview,
    )
    .await
    {
        Ok(p) => p,
        Err(frame) => return frame,
    };

    let defender_extinct = plan.defender_extinct_reason.is_some();

    #[cfg(test)]
    notify_before_apply_paint_tx(state).await;

    let batch_id_for_log = batch_discount.as_ref().map(|(bid, _)| *bid).unwrap_or(0);
    let commit_ctx = match tx::apply_paint_in_tx(
        state,
        uid,
        msg,
        season_id,
        expected_map_gen,
        rules_cfg,
        session_ctx,
        deferred_log.is_some(),
        batch_id_for_log,
        batch_segment_id,
        plan,
    )
    .await
    {
        Ok(ctx) => ctx,
        Err(frame) => return frame,
    };

    // 両経路ともDB確定後、操作ロックを解放する前に端数を精算する。
    let settle = || update_batch_discount_after_commit(
        state, uid, batch_discount.as_mut(), pending_batch_discount_update,
    );
    if defender_extinct {
        commit_extinction_action(commit_ctx, deferred_log, action_guard, settle).await
    } else {
        commit_standard_action(commit_ctx, deferred_log, action_guard, settle).await
    }
}

/// action_mutex 下の読み取り専用検証・割引計算・開戦ゲート・滅亡差分事前計算を BEGIN IMMEDIATE 前に完遂する
#[allow(clippy::too_many_arguments)]
async fn prepare_paint_plan(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    season_id: i64,
    expected_map_gen: u64,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    session_ctx: Option<super::ActionSessionContext<'_>>,
    batch_discount: Option<(u32, &mut Option<BatchEncirclementDiscountState>)>,
    preview: Option<discount::EncirclementPreview>,
) -> Result<(PreparedPaintPlan, Option<BatchEncirclementDiscountState>), Vec<u8>> {
    // 5. 操作者コンテキストの取得と期待所属・権限・AP<=0 早期拒否
    let mut actor = super::load_actor_faction_context(state, uid, season_id).await?;
    super::verify_expected_faction_after_lock(state, uid, msg, &actor, session_ctx)?;

    if matches!(msg.mode, ActionMode::PaintColored) && !actor.can_recolor_eff {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            0,
            0,
            "所属勢力でマス色変更権限がありません",
        ));
    }

    // ActionMode::Paint / PaintColored の最小コストは通常 1 AP 以上だが、
    // 複数選択バッチ内の包囲ボーナス累積差分ステップでは 0 AP 消費となり得るため、
    // 既に包囲累積が進んでいるバッチ中のみ早期リターンを回避する
    let may_have_zero_cost_batch_step = discount::active_matching_batch_discount(
        batch_discount.as_ref().map(|(bid, st)| (*bid, st.as_ref())),
        season_id,
        expected_map_gen,
        uid,
        actor.my_faction_id,
        cost_cfg,
        rules_cfg,
    )
    .is_some_and(|s| s.raw_cost_sum > 0);
    if matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored)
        && actor.current_ap <= 0
        && !may_have_zero_cost_batch_step
    {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            0,
            0,
            &format!("APが不足しています（保有: {} AP）", actor.current_ap),
        ));
    }

    // 6. board.read() ロック内でアクションを評価する（write ロックは取らない）
    let mut fid = actor.my_faction_id;
    let (x, y) = (msg.x as usize, msg.y as usize);
    let target = {
        let board = state.board.read();
        (x < board.width && y < board.height).then(|| board.cells[board.idx(x, y)].faction_id)
    };
    // 同盟国領の重ね塗りは領有国の補給で評価する。権限・AP・所属確認は操作者のまま。
    let support_enabled = actor.allied && !msg.condition.is_some_and(|c| c.disable_alliance_support);
    if support_enabled && matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored) {
        if let Some(t) = target.filter(|&t| t != 0 && t != fid) {
            let allied: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM alliance_members a JOIN alliance_members b
                 ON a.alliance_id=b.alliance_id AND a.season_id=b.season_id
                 WHERE a.season_id=? AND a.faction_id=? AND b.faction_id=?)")
                .bind(season_id).bind(fid).bind(t).fetch_one(&state.pool).await
                .map_err(|_| internal_error(actor.current_ap_wire))?;
            if allied {
                fid = t;
            }
        }
    }
    // 空き地では支援国の中核距離・隣接/海上補給が影響する。自国隣接で距離加算なしなら照会不要。
    let mut ids = None;
    if support_enabled {
        if let Some(t) = target.filter(|&t| t != fid) {
            let needs_ids = if t != 0 {
                true
            } else {
                let threshold = cost_cfg.core_distance_threshold as usize;
                let (self_adj, within_threshold) = {
                    let b = state.board.read();
                    let adj = b.has_adjacent_faction(x, y, fid)
                        && b.has_supplied_adjacent_faction_with_support(x, y, fid, None, None);
                    let near = cost_cfg.core_distance_rate.round() < 1.0
                        || b.nearest_core_distance_with_cutoff(x, y, fid, Some(threshold))
                            .is_some_and(|d| d <= threshold);
                    (adj, near)
                };
                !self_adj || !within_threshold
            };
            if needs_ids {
                ids = crate::db::support::for_action(&state.pool, season_id, fid, t)
                    .await
                    .map_err(|e| {
                        tracing::error!("同盟支援取得失敗: {e}");
                        internal_error(actor.current_ap_wire)
                    })?;
            }
        }
    }
    let support = ids.as_deref().unwrap_or(std::slice::from_ref(&fid));
    // 操作の支援OFFでも防衛補給は有効。盤面に残る別時点の支援表を参照しない。
    let mut sea_supply_support = crate::board::SeaSupplySupport::new();
    if let Some(ref sup_ids) = ids {
        if sup_ids.len() >= 2 && target == Some(0) {
            sea_supply_support.insert((fid, 0), sup_ids.clone().into());
        }
    }
    let mut supply_owners = Vec::new();
    let mut overseas = false;
    let mut supplied_actor = None;
    // action_mutex 内で同じ盤面・港版を事前評価と本評価に使用する。
    let needs_reinforce_ports = target == Some(fid) && fid != 0
        && matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored) && {
            let b = state.board.read();
            let c = b.cells[b.idx(x, y)];
            c.is_land() && !c.is_core() && !b.local_core_supply(x, y, fid)
                && crate::board::is_cell_coastal_4(&b.cells, b.width, b.height, x, y)
        };
    let mut own_port_seas = if needs_reinforce_ports {
        get_or_build_faction_port_seas_blocking(state, season_id, expected_map_gen, fid).await
    } else { None };
    let mut neutral_coastal_non_adj = false;
    let mut domestic_eval = None;
    if let Some(t) = target {
        let board = state.board.read();
        let cell = board.cells[board.idx(x, y)];
        let paint = matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored)
            && cell.is_land() && fid != 0;
        if t != 0 && t != fid {
            // 隣接候補だけが共同参戦港によって経由国に変わり得る。
            overseas = true;
            for id in crate::board::supply_priority(support, fid) {
                if !board.has_adjacent_faction(x, y, id) {
                    continue;
                }
                if board.has_supplied_adjacent_faction_with_support(
                    x, y, id, None, Some(&sea_supply_support),
                ) {
                    overseas = false;
                    if id == fid { supplied_actor = Some((x, y, id)); }
                    // これより優先度の高い未確定候補だけ共同参戦港を照合する。
                    break;
                } else if paint && actor.allied {
                    supply_owners.push(id);
                }
            }
        } else if paint && t == 0 {
            let own_adj = board.has_adjacent_faction(x, y, fid);
            if !own_adj {
                neutral_coastal_non_adj = board.has_any_territory_cell(fid)
                    && crate::board::is_cell_coastal_4(&board.cells, board.width, board.height, x, y);
            }
            if actor.allied && support_enabled {
                for &id in support {
                    if id != fid && board.has_adjacent_faction(x, y, id) && !supply_owners.contains(&id) {
                        supply_owners.push(id);
                    }
                }
            }
        } else if paint && actor.allied && !cell.is_core() {
            // 自力で補給できれば評価結果を再利用。飛び地は支援で通常取得に変わるため再評価する。
            match evaluate_board_for_paint(
                &board, &actor, fid, msg, cost_cfg, rules_cfg, support, own_port_seas.as_deref(), Some(&sea_supply_support), None,
            ) {
                Ok(eval) if !eval.is_enclave => domestic_eval = Some(eval),
                _ => supply_owners.push(fid),
            }
        }
    }
    for owner in supply_owners {
        let entries = crate::db::support::for_faction(&state.pool, season_id, owner)
            .await
            .map_err(|e| {
                tracing::error!("海上補給サポート取得失敗: {e}");
                internal_error(actor.current_ap_wire)
            })?;
        sea_supply_support.extend(entries);
        if let Some(transit) = crate::db::support::for_faction_transit(&state.pool, season_id, owner)
            .await
            .map_err(|e| {
                tracing::error!("同盟領土補給サポート取得失敗: {e}");
                internal_error(actor.current_ap_wire)
            })?
        {
            sea_supply_support.insert((owner, 0), transit);
        }
    }
    if neutral_coastal_non_adj {
        own_port_seas = get_or_build_faction_port_seas_blocking(state, season_id, expected_map_gen, fid).await;
    }
    let mut eval = if let Some(eval) = domestic_eval {
        eval
    } else if overseas {
        let board = std::sync::Arc::clone(&state.board);
        let (cost, rules) = (*cost_cfg, *rules_cfg);
        let ap = actor.current_ap_wire;
        let (returned_actor, result) = tokio::task::spawn_blocking(move || {
            let support = ids.as_deref().unwrap_or(std::slice::from_ref(&actor.my_faction_id));
            let result = evaluate_board_for_paint(
                &board.read(),
                &actor,
                fid,
                msg,
                &cost,
                &rules,
                support,
                None,
                Some(&sea_supply_support),
                None,
            );
            (actor, result)
        }).await.map_err(|e| {
            tracing::error!("海上侵攻評価失敗: {e}");
            internal_error(ap)
        })?;
        actor = returned_actor;
        result?
    } else {
        evaluate_board_for_paint(
            &state.board.read(),
            &actor,
            fid,
            msg,
            cost_cfg,
            rules_cfg,
            support,
            own_port_seas.as_deref(),
            Some(&sea_supply_support),
            supplied_actor,
        )?
    };
    if fid != actor.my_faction_id {
        debug_assert_eq!(eval.kind, ActionKind::Reinforce);
        eval.support_owner = Some(fid);
    }
    // AP・権限・開戦確認は操作者、旧中核復活と領土更新は経由国に帰属する。
    let owner = eval.support_owner.unwrap_or(actor.my_faction_id);
    if msg.condition.and_then(|c| c.expected_owner).is_some_and(|expected| expected != owner) {
        return Err(encode_action_result(
            STATUS_ERROR, actor.current_ap_wire, eval.target_faction, eval.cost,
            "領有者が変わりました。再見積もりしてください",
        ));
    }
    let recipient: Option<(String, u8, i64)> = if eval.support_owner.is_some() {
        Some(sqlx::query_as("SELECT name, color_id, initial_core_used FROM factions WHERE id=? AND season_id=?")
            .bind(owner).bind(season_id).fetch_one(&state.pool).await
            .map_err(|_| internal_error(actor.current_ap_wire))?)
    } else {
        None
    };
    let mut board_eval = prepare_board_effects(
        &state.board.read(), owner, recipient.as_ref().map_or(actor.initial_core_used, |r| r.2),
        msg, rules_cfg, eval,
    );
    if let Some(war_confirm) = msg.confirm_war {
        let is_enemy_capture = matches!(
            board_eval.eval.kind,
            ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore
        );
        let target = board_eval.eval.target_faction;
        if war_confirm.target_faction == 0
            || war_confirm.actor_faction == 0
            || war_confirm.max_cost_ap.is_none()
        {
            return Err(encode_action_result(
                STATUS_ERROR,
                actor.current_ap_wire,
                target,
                board_eval.eval.cost,
                "開戦確認にはページを再読み込みしてください",
            ));
        }
        if !is_enemy_capture
            || war_confirm.target_faction != target
            || war_confirm.actor_faction != actor.my_faction_id
        {
            let message = if war_confirm.actor_faction != actor.my_faction_id {
                "所属勢力が変わりました。再確認してください"
            } else {
                "対象勢力が変わりました。再確認してください"
            };
            return Err(encode_action_result(
                STATUS_ERROR,
                actor.current_ap_wire,
                target,
                board_eval.eval.cost,
                message,
            ));
        }
    }
    if board_eval.deferred_quota > 0 {
        let board = std::sync::Arc::clone(&state.board);
        let fid = owner;
        let quota = board_eval.deferred_quota;
        board_eval.linked_core_promotions = tokio::task::spawn_blocking(move || {
            board.read().collect_connected_initial_core_promotions(
                msg.x as usize, msg.y as usize, fid, quota,
            )
        }).await.map_err(|e| {
            tracing::error!("初期中核昇格の探索失敗: {e}");
            internal_error(actor.current_ap_wire)
        })?;
    }
    let defender_extinct = board_eval.defender_extinct_reason.is_some();

    // 6.5. 戦争中敵領土に対する包囲攻撃ボーナスを AP 不足判定前に適用する
    let is_batch = batch_discount.is_some();
    let discount_out = discount::resolve_attack_discount(
        state,
        uid,
        msg,
        season_id,
        expected_map_gen,
        &actor,
        &mut board_eval.eval,
        board_eval.pre_enc_ticks,
        preview,
        cost_cfg,
        rules_cfg,
        batch_discount,
    )
    .await?;

    let war_cost_exceeded = msg
        .confirm_war
        .is_some_and(|wc| wc.max_cost_ap.map_or(true, |max_ap| board_eval.eval.cost > max_ap));
    let non_war_cost_exceeded = msg.confirm_war.is_none()
        && msg
            .condition
            .and_then(|c| c.max_cost_ap)
            .is_some_and(|max_ap| board_eval.eval.cost > max_ap);
    if non_war_cost_exceeded {
        let message = if is_batch {
            "消費APが見積もりを超えました。再見積もりしてください".to_string()
        } else {
            format!(
                "消費APが変更されました（必要: {} AP）。新しい消費APで再確認してください",
                board_eval.eval.cost
            )
        };
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            board_eval.eval.target_faction,
            board_eval.eval.cost,
            &message,
        ));
    }
    let cost_i64 = board_eval.eval.cost as i64;
    if !war_cost_exceeded && actor.current_ap < cost_i64 {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            0,
            board_eval.eval.cost,
            &format!(
                "APが不足しています（必要: {} AP / 保有: {} AP）",
                board_eval.eval.cost, actor.current_ap
            ),
        ));
    }

    // 7. 敵マス上書き時の戦争状態・保護期間・停戦・開戦権限・承認AP上限チェック
    let newly_declared_war = check_war_declaration_gate(
        state,
        season_id,
        &actor,
        board_eval.eval,
        msg.confirm_war,
        discount_out.cached_at_war,
    )
    .await?;

    if let Some((name, color, used)) = recipient {
        actor.my_faction_id = owner;
        actor.my_faction_i64 = i64::from(owner);
        actor.faction_name = name;
        actor.faction_color_id = color;
        actor.initial_core_used = used;
        // 共同参戦済みの支援で経由国の保護を解除しない。
        actor.my_protection_remaining_ticks = 0;
        board_eval.eval.custom_color = None;
    }

    // 滅亡時は盤面差分・チャンクBLOB抽出を BEGIN IMMEDIATE 取得前に完了させ、SQLite 書き込みロック保持時間を最小化する
    let extinction_payloads = if defender_extinct {
        let payloads = precompute_extinction_payloads(
            state,
            msg,
            uid,
            actor.my_faction_id,
            actor.faction_color_id,
            board_eval.eval,
            board_eval.prev_cell.faction_id,
            board_eval.will_consume_initial_core,
            board_eval.linked_core_promotions.clone(),
            *rules_cfg,
        )
        .await
        .map_err(|e| {
            tracing::error!("勢力滅亡差分収集タスクに失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?;
        Some(payloads)
    } else {
        None
    };

    Ok((
        PreparedPaintPlan {
            actor,
            eval: board_eval.eval,
            prev_cell: board_eval.prev_cell,
            will_consume_initial_core: board_eval.will_consume_initial_core,
            linked_core_promotions: board_eval.linked_core_promotions,
            defender_extinct_reason: board_eval.defender_extinct_reason,
            defender_ports_unchanged: discount_out.defender_ports_unchanged,
            newly_declared_war,
            extinction_payloads,
        },
        discount_out.pending_batch_discount_update,
    ))
}

/// 非隣接の沿岸無主地塗り向けに、自勢力の発進港海域キャッシュをロック外またはブロッキング処理で取得・温める
pub(super) async fn prewarm_neutral_port_seas_if_needed(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
) {
    if !matches!(msg.mode, ActionMode::Paint | ActionMode::PaintColored) {
        return;
    }
    let season_id = state.current_season_id();
    let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(test)]
    let _ = super::PREWARM_READS.try_with(|n| n.set(n.get()+1));
    let Ok(actor) = super::load_actor_faction_context(state, uid, season_id).await else {
        return;
    };
    if actor.my_faction_id == 0 {
        return;
    }
    let needs_port_seas = {
        let board = state.board.read();
        let (x, y) = (msg.x as usize, msg.y as usize);
        x < board.width
            && y < board.height
            && board.cells[board.idx(x, y)].is_land()
            && board.cells[board.idx(x, y)].faction_id == 0
            && !board.has_adjacent_faction(x, y, actor.my_faction_id)
            && board.has_any_territory_cell(actor.my_faction_id)
            && crate::board::is_cell_coastal_4(&board.cells, board.width, board.height, x, y)
    };
    if !needs_port_seas {
        return;
    }
    let _ = get_or_build_faction_port_seas_blocking(state, season_id, map_gen, actor.my_faction_id).await;
}

/// 発進港海域キャッシュを取得する。ミス時のみ spawn_blocking で構築してバージョン一致時に格納する。
async fn get_or_build_faction_port_seas_blocking(
    state: &AppState,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> Option<std::sync::Arc<std::collections::HashSet<(u16, u32)>>> {
    let (global_ver, fid_ver, cached) =
        state.try_get_cached_faction_port_seas(season_id, map_gen, faction_id);
    if let Some(seas) = cached {
        return Some(seas);
    }
    let board = std::sync::Arc::clone(&state.board);
    let built = tokio::task::spawn_blocking(move || {
        let b = board.read();
        let topo = b.get_or_build_terrain_topology();
        if !topo.has_sea || topo.sea_region_id.len() != b.cells.len() {
            return None;
        }
        Some(std::sync::Arc::new(
            crate::board::collect_faction_port_seas_for_faction(&b, &topo.sea_region_id, faction_id),
        ))
    })
    .await
    .ok()??;
    state.store_cached_faction_port_seas(
        season_id,
        map_gen,
        faction_id,
        global_ver,
        fid_ver,
        std::sync::Arc::clone(&built),
    );
    Some(built)
}

/// 操作者の権限と利用可能な経路からコストと領有勢力を決める
fn evaluate_board_for_paint(
    board: &crate::board::Board,
    actor: &ActorFactionContext,
    fid: u16,
    msg: ClientActionMsg,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    ids: &[u16],
    own_port_seas: Option<&std::collections::HashSet<(u16, u32)>>,
    sea_supply_support: Option<&crate::board::SeaSupplySupport>,
    supplied_actor: Option<(usize, usize, u16)>,
) -> Result<EvaluatedAction, Vec<u8>> {
    board
        .evaluate_with_supply_proof(
            msg.x as usize,
            msg.y as usize,
            fid,
            msg.mode,
            msg.color_id,
            cost_cfg,
            rules_cfg,
            ids,
            msg.condition,
            own_port_seas,
            sea_supply_support,
            supplied_actor,
        )
        .map_err(|err| {
            encode_action_result(
                STATUS_ERROR,
                actor.current_ap_wire,
                0,
                0,
                &action_error_text(&err, rules_cfg.max_layers),
            )
        })
}

fn prepare_board_effects(
    board: &crate::board::Board,
    owner: u16,
    initial_core_used: i64,
    msg: ClientActionMsg,
    rules_cfg: &GameRulesConfig,
    eval: EvaluatedAction,
) -> BoardPaintEvaluation {
    let initial_core_remaining_count: u32 = if initial_core_used >= 0 {
        rules_cfg
            .initial_core_quota
            .saturating_sub(initial_core_used as u32)
    } else {
        0
    };
    let idx = board.idx(msg.x as usize, msg.y as usize);
    let prev_cell = board.cells[idx];
    let will_consume_initial_core = board.should_consume_initial_core_for_action(
        msg.x as usize,
        msg.y as usize,
        owner,
        eval,
        initial_core_remaining_count,
    );
    let next_is_core = super::predict_next_is_core(
        eval.kind,
        prev_cell,
        owner,
        will_consume_initial_core,
    );
    let attacker_gained_core =
        next_is_core && !(prev_cell.faction_id == owner && prev_cell.is_core());
    let remaining_quota_for_links =
        initial_core_remaining_count.saturating_sub(u32::from(will_consume_initial_core));
    let quota = if attacker_gained_core { remaining_quota_for_links } else { 0 };
    let deferred_quota = if quota > 0
        && board.count_faction_territory_and_cores(owner).0 > 10_000
    {
        quota
    } else {
        0
    };
    let linked_core_promotions = if quota > 0 && deferred_quota == 0 {
        board.collect_connected_initial_core_promotions(
            msg.x as usize,
            msg.y as usize,
            owner,
            remaining_quota_for_links,
        )
    } else {
        Vec::new()
    };
    let defender_extinct_reason =
        if prev_cell.faction_id != 0 && prev_cell.faction_id != owner {
            if eval.kind == ActionKind::CaptureEnemyCore
                && !board.has_other_core_cell(prev_cell.faction_id, msg.x as usize, msg.y as usize)
            {
                Some("no_core")
            } else if eval.kind == ActionKind::CaptureEnemyNormal
                && !board.has_other_territory_cell(
                    prev_cell.faction_id,
                    msg.x as usize,
                    msg.y as usize,
                )
            {
                Some("no_territory")
            } else {
                None
            }
        } else {
            None
        };
    let pre_enc_ticks =
        if eval.kind == ActionKind::CaptureEnemyNormal && rules_cfg.encirclement_capture_ticks > 0 {
            board
                .cell_encirclement
                .get(&idx)
                .filter(|e| e.owner_faction_id == eval.target_faction)
                .map_or(0, |e| e.ticks)
        } else {
            0
        };
    BoardPaintEvaluation {
        eval,
        prev_cell,
        will_consume_initial_core,
        linked_core_promotions,
        deferred_quota,
        defender_extinct_reason,
        pre_enc_ticks,
    }
}

/// 敵マス上書き時の戦争状態・相手保護期間・停戦・開戦権限・開戦確認を検証する
async fn check_war_declaration_gate(
    state: &AppState,
    season_id: i64,
    actor: &ActorFactionContext,
    eval: EvaluatedAction,
    confirm_war: Option<WarConfirm>,
    cached_at_war: Option<bool>,
) -> Result<Option<u16>, Vec<u8>> {
    if !matches!(
        eval.kind,
        ActionKind::CaptureEnemyNormal | ActionKind::CaptureEnemyCore
    ) {
        return Ok(None);
    }

    let (fa, fb) = war_pair(actor.my_faction_id, eval.target_faction);
    let at_war = if let Some(cached) = cached_at_war {
        cached
    } else {
        sqlx::query(
            "SELECT 1 FROM diplomacy_wars WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
        )
        .bind(season_id)
        .bind(fa)
        .bind(fb)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| {
            tracing::error!("外交状態確認に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?
        .is_some()
    };

    if at_war {
        if let Some(wc) = confirm_war {
            if wc.max_cost_ap.map_or(true, |max_ap| eval.cost > max_ap) {
                return Err(encode_action_result(
                    STATUS_WAR_CONFIRM,
                    actor.current_ap_wire,
                    eval.target_faction,
                    eval.cost,
                    &format!(
                        "消費APが変更されました（必要: {} AP）。新しい消費APで再確認してください",
                        eval.cost
                    ),
                ));
            }
        }
        return Ok(None);
    }

    let allied: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM alliance_members a JOIN alliance_members b ON a.alliance_id=b.alliance_id WHERE a.season_id=? AND a.faction_id=? AND b.faction_id=?)")
        .bind(season_id).bind(fa).bind(fb).fetch_one(&state.pool).await
        .map_err(|e| {tracing::error!("同盟確認失敗: {}",e); internal_error(actor.current_ap_wire)})?;
    if allied {
        return Err(encode_action_result(STATUS_ERROR, actor.current_ap_wire, eval.target_faction, eval.cost, "同盟国は攻撃できません"));
    }
    let prot_relation: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM protectorates
            WHERE season_id=?1
              AND ((suzerain_faction_id=?2 AND protectorate_faction_id=?3)
                OR (suzerain_faction_id=?3 AND protectorate_faction_id=?2))
        )",
    )
    .bind(season_id)
    .bind(fa)
    .bind(fb)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("保護国関係確認失敗: {}", e);
        internal_error(actor.current_ap_wire)
    })?;
    if prot_relation {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            eval.target_faction,
            eval.cost,
            "保護国関係にある勢力は攻撃できません",
        ));
    }
    let prot_ally_blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM protectorates p
            JOIN factions s ON s.season_id=p.season_id AND s.id=p.suzerain_faction_id AND s.is_extinct=0
            JOIN alliance_members m1 ON m1.season_id=p.season_id AND m1.faction_id=p.suzerain_faction_id
            JOIN alliance_members m2 ON m2.alliance_id=m1.alliance_id
            WHERE p.season_id=?1
              AND ((p.protectorate_faction_id=?2 AND m2.faction_id=?3)
                OR (p.protectorate_faction_id=?3 AND m2.faction_id=?2))
        )",
    )
    .bind(season_id)
    .bind(fa)
    .bind(fb)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("保護国・同盟整合確認失敗: {}", e);
        internal_error(actor.current_ap_wire)
    })?;
    if prot_ally_blocked {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            eval.target_faction,
            eval.cost,
            "同盟国の保護国（または宗主国の同盟国）は攻撃できません",
        ));
    }
    let target_protection: i64 = sqlx::query_scalar(
        "SELECT protection_remaining_ticks FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(eval.target_faction as i64)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("保護期間確認に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?
    .unwrap_or(0);
    if target_protection > 0 {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            eval.target_faction,
            eval.cost,
            &format!(
                "この勢力は設立後の保護期間中のため攻撃できません（残り {} Tick）",
                target_protection
            ),
        ));
    }

    let truce_remaining: Option<i64> = sqlx::query_scalar(
        "SELECT remaining_ticks FROM diplomacy_truces WHERE season_id = ? AND faction_a = ? AND faction_b = ? AND remaining_ticks > 0",
    )
    .bind(season_id)
    .bind(fa)
    .bind(fb)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| {
        tracing::error!("停戦状態確認に失敗しました: {}", e);
        internal_error(actor.current_ap_wire)
    })?;
    if let Some(rem) = truce_remaining {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            eval.target_faction,
            eval.cost,
            &format!(
                "この勢力とは停戦期間中のため攻撃できません（残り {} Tick）",
                rem
            ),
        ));
    }

    let invited = crate::db::wars::has_invitation(
        &state.pool, season_id, actor.my_faction_i64, None, Some(i64::from(eval.target_faction)),
    ).await
        .map_err(|e| {tracing::error!("参戦確認失敗: {}",e); internal_error(actor.current_ap_wire)})?;
    if invited {
        return Err(encode_action_result(STATUS_ERROR, actor.current_ap_wire, eval.target_faction, eval.cost, "勢力主・副主が「戦争・停戦」から参戦できます"));
    }

    if !actor.can_declare_war {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            eval.target_faction,
            eval.cost,
            "非戦争状態の勢力への攻撃には開戦権限が必要です",
        ));
    }

    match confirm_war {
        None => {
            let confirm_msg = if actor.my_protection_remaining_ticks > 0 {
                format!(
                    "非戦争状態の勢力マスを上書きすると即座に開戦し、自勢力の保護期間（残り {} Tick）が解除されます",
                    actor.my_protection_remaining_ticks
                )
            } else {
                "非戦争状態の勢力マスを上書きすると即座に開戦します".to_string()
            };
            return Err(encode_action_result(
                STATUS_WAR_CONFIRM,
                actor.current_ap_wire,
                eval.target_faction,
                eval.cost,
                &confirm_msg,
            ));
        }
        Some(wc) if wc.max_cost_ap.map_or(true, |max_ap| eval.cost > max_ap) => {
            let confirm_msg = if actor.my_protection_remaining_ticks > 0 {
                format!(
                    "消費APが変更されました（必要: {} AP）。新しい消費APで再確認してください（開戦すると自勢力の保護期間 残り {} Tick も解除されます）",
                    eval.cost, actor.my_protection_remaining_ticks
                )
            } else {
                format!(
                    "消費APが変更されました（必要: {} AP）。新しい消費APで再確認してください",
                    eval.cost
                )
            };
            return Err(encode_action_result(
                STATUS_WAR_CONFIRM,
                actor.current_ap_wire,
                eval.target_faction,
                eval.cost,
                &confirm_msg,
            ));
        }
        Some(_) => {}
    }

    Ok(Some(eval.target_faction))
}

/// コミット成功（STATUS_OK）時のみバッチ攻撃割引の累積状態・アイドル期限を更新する
fn update_batch_discount_after_commit(
    state: &AppState,
    uid: i64,
    batch_discount: Option<&mut (u32, &mut Option<BatchEncirclementDiscountState>)>,
    pending_batch_discount_update: Option<BatchEncirclementDiscountState>,
) {
    let Some((batch_id, state_opt)) = batch_discount else {
        return;
    };
    if let Some(updated) = pending_batch_discount_update {
        // 計算時に参照した残高世代のみ差し引き、失効後の新世代残高や同一世代の後着加算を壊さない。
        if updated.carried_debt > 0 {
            let debt_key = (uid, updated.season_id, updated.map_generation, updated.faction_id);
            let (debt_x100, ttl_ms, debt_version) = {
                let _debt_guard = state.batch_discount_debt_lock.write();
                state
                    .batch_discount_rounding_debt
                    .remove_if_mut(&debt_key, |_, balance| {
                        if balance.2 != updated.carried_debt_generation {
                            return false;
                        }
                        if balance.1.elapsed() >= std::time::Duration::from_secs(60) {
                            return true;
                        }
                        balance.0 = balance.0.saturating_sub(updated.carried_debt);
                        balance.0 == 0
                    });
                let ver = state
                    .batch_discount_debt_seq
                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                    + 1;
                let (debt, ttl) = if let Some(entry) = state.batch_discount_rounding_debt.get(&debt_key) {
                    let (d, recorded_at, _) = *entry.value();
                    let elapsed = recorded_at.elapsed();
                    if elapsed < std::time::Duration::from_secs(60) {
                        (
                            d,
                            std::time::Duration::from_secs(60)
                                .saturating_sub(elapsed)
                                .as_millis()
                                .min(u64::MAX as u128) as u64,
                        )
                    } else {
                        (0, 0)
                    }
                } else {
                    (0, 0)
                };
                (debt, ttl, ver)
            };
            discount::notify_batch_discount_debt_updated_snapshot(
                state,
                uid,
                updated.season_id,
                updated.map_generation,
                updated.faction_id,
                debt_x100,
                ttl_ms,
                debt_version,
            );
        }
        **state_opt = Some(updated);
    } else if let Some(existing) = state_opt.as_mut() {
        // 非割引マスを挟んでもバッチ最大寿命・ステップ上限内ならアイドル期限を延長し、超過済みなら破棄する
        if existing.batch_id == *batch_id && existing.user_id == uid {
            if existing.is_idle_expired(super::super::batch_log::BATCH_FLUSH_IDLE_TIMEOUT) {
                discount::record_batch_discount_rounding_debt(state, existing);
                **state_opt = None;
            } else {
                existing.last_updated_at = tokio::time::Instant::now();
            }
        }
    }
}

#[cfg(test)]
type BeforeApplyPaintTxHookEntry = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(test)]
fn before_apply_paint_tx_hooks() -> &'static parking_lot::Mutex<
    std::collections::HashMap<usize, BeforeApplyPaintTxHookEntry>,
> {
    static HOOKS: std::sync::OnceLock<
        parking_lot::Mutex<std::collections::HashMap<usize, BeforeApplyPaintTxHookEntry>>,
    > = std::sync::OnceLock::new();
    HOOKS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(test)]
pub(crate) struct BeforeApplyPaintTxHookGuard {
    key: usize,
}

#[cfg(test)]
impl Drop for BeforeApplyPaintTxHookGuard {
    fn drop(&mut self) {
        before_apply_paint_tx_hooks().lock().remove(&self.key);
    }
}

/// 指定した AppState の `prepare_paint_plan` 完了直後・`apply_paint_in_tx` 開始直前で一時停止するテスト用フック
#[cfg(test)]
pub(crate) fn install_before_apply_paint_tx_hook(
    state: &AppState,
    entered: std::sync::Arc<tokio::sync::Notify>,
    proceed: std::sync::Arc<tokio::sync::Notify>,
) -> BeforeApplyPaintTxHookGuard {
    let key = std::sync::Arc::as_ptr(&state.board) as usize;
    before_apply_paint_tx_hooks()
        .lock()
        .insert(key, (entered, proceed));
    BeforeApplyPaintTxHookGuard { key }
}

#[cfg(test)]
async fn notify_before_apply_paint_tx(state: &AppState) {
    let key = std::sync::Arc::as_ptr(&state.board) as usize;
    let hook = before_apply_paint_tx_hooks().lock().remove(&key);
    if let Some((entered, proceed)) = hook {
        entered.notify_one();
        proceed.notified().await;
    }
}

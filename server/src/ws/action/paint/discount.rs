use super::internal_error;
use super::super::{ActorFactionContext, BatchEncirclementDiscountState};
use crate::board::{
    apply_attack_discount, effective_encirclement_discount_pct,
    inspect_cell_encirclement_with_port_seas, is_obviously_not_encircled, ActionKind,
    AttackDiscountAccumulator, CostConfig, EvaluatedAction, GameRulesConfig,
};
use crate::protocol::{encode_action_result, ClientActionMsg, STATUS_ERROR};
use crate::state::AppState;
use std::sync::atomic::Ordering;

pub(in crate::ws::action) struct EncirclementPreview {
    version: (i64, u64, u64, u64),
    snapshot: u64,
    ports: Vec<u16>,
    port_global_ver: u64,
    port_versions: Vec<(u16, u64)>,
    target: u16,
    enemies: std::collections::HashSet<u16>,
    capture_ticks: u8,
    max_pct: u8,
    ports_unchanged: bool,
    pct: u8,
}

impl EncirclementPreview {
    pub(in crate::ws::action) fn is_current(&self, state: &AppState) -> bool {
        self.version == preview_version(state)
            && state.port_seas_versions_match(self.port_global_ver, &self.port_versions)
            && state.preview_unchanged(
                self.snapshot,
                std::iter::once(self.target).chain(self.enemies.iter().chain(&self.ports).copied()),
            )
    }
}

fn preview_version(state: &AppState) -> (i64, u64, u64, u64) {
    (
        state.current_season_id(),
        state.map_generation.load(Ordering::Acquire),
        state.preview_bulk_epoch.load(Ordering::Acquire),
        state.diplomacy_cache_epoch.load(Ordering::Acquire),
    )
}

// 操作の可否・AP・戦争状態はロック後に確定する。先読みできなければ通常判定に戻す。
pub(in crate::ws::action) async fn preview_encirclement(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    is_batch: bool,
) -> Option<EncirclementPreview> {
    if matches!(msg.mode, crate::board::ActionMode::Recolor) {
        return None;
    }
    let permit = state.encirclement_diag_sem.clone().try_acquire_owned().ok()?;
    let version = preview_version(state);
    let snapshot = state.snapshot_version.load(Ordering::Acquire);
    let rules = state.current_game_rules();
    let cost = state.current_cost_config();
    let capture_ticks = rules.encirclement_capture_ticks;
    let max_pct = cost.encirclement_attack_discount_pct;
    let (target, one_ap_actor) = {
        let board = state.board.read();
        let (x, y) = (msg.x as usize, msg.y as usize);
        if x >= board.width || y >= board.height {
            return None;
        }
        let idx = board.idx(x, y);
        let cell = board.cells[idx];
        let ticks = board.cell_encirclement.get(&idx).map_or(0, |e| e.ticks);
        if cell.faction_id == 0 || cell.is_core()
            || effective_encirclement_discount_pct(max_pct, ticks, capture_ticks) == 0
        {
            return None;
        }
        let candidate = if is_batch {
            None
        } else {
            board.adjacent_one_ap_attacker(x, y, &cost)
        };
        (cell.faction_id, candidate)
    };
    // 操作勢力の交戦行だけで支援の可能性を確認。候補なし・一括では副問い合わせを実行しない。
    let rows: Vec<(i64, i64, bool)> = sqlx::query_as(
        "SELECT CASE WHEN w.faction_a = ?1 THEN w.faction_b ELSE w.faction_a END, u.faction_id,
                CASE WHEN u.faction_id = ?4 AND ?4 IN (w.faction_a, w.faction_b) THEN
                    NOT EXISTS(SELECT 1 FROM alliance_members WHERE season_id=?3 AND faction_id=?4)
                    AND NOT EXISTS(SELECT 1 FROM protectorates WHERE season_id=?3
                                   AND (suzerain_faction_id=?4 OR protectorate_faction_id=?4))
                ELSE 0 END
         FROM diplomacy_wars w JOIN users u ON u.id = ?2
         WHERE w.season_id = ?3 AND ?1 IN (w.faction_a, w.faction_b)
           AND u.ap > 0 AND u.faction_id IS NOT NULL AND u.faction_id != ?1",
    )
    .bind(i64::from(target)).bind(uid).bind(version.0).bind(one_ap_actor)
    .fetch_all(&state.pool).await.ok()?;
    let (_, _, single_one_ap) = rows.iter().find(|(enemy, actor, _)| enemy == actor)?;
    // 割引率をキャッシュせず、ロック取得後は常に正式評価する。待機中に2AP以上に
    // 変わった場合も resolve_attack_discount が最新の盤面で包囲を再判定する。
    if *single_one_ap && version == preview_version(state)
        && snapshot == state.snapshot_version.load(Ordering::Acquire)
        && cost == state.current_cost_config()
    {
        return None;
    }
    let enemies = rows.into_iter().filter_map(|(fid, _, _)| u16::try_from(fid).ok()).collect();
    let mut ports_unchanged = false;
    let mut ports = Vec::new();
    let mut port_global_ver = 0u64;
    let mut port_versions = Vec::new();
    let pct = evaluate_realtime_encirclement_discount(
        state,
        msg,
        version.0,
        version.1,
        target,
        &enemies,
        &cost,
        &rules,
        0,
        &mut ports_unchanged,
        Some((permit, &mut ports, &mut port_global_ver, &mut port_versions)),
    )
    .await
    .ok()?;
    Some(EncirclementPreview {
        version,
        snapshot,
        ports,
        port_global_ver,
        port_versions,
        target,
        enemies,
        capture_ticks,
        max_pct,
        ports_unchanged,
        pct,
    })
}

/// 攻撃割引（包囲ボーナス・バッチ累積）の解決結果
pub(super) struct AttackDiscountOutcome {
    pub(super) cached_at_war: Option<bool>,
    pub(super) defender_ports_unchanged: bool,
    pub(super) pending_batch_discount_update: Option<BatchEncirclementDiscountState>,
}

const BATCH_ROUNDING_DEBT_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// 終了・切替されたバッチに四捨五入の切捨て余剰（実負担 < 割引後厳密値）があれば次バッチへ持ち越す。
/// 現在のシーズン・盤面世代と一致する場合は、ロック下で取得した `(debt_x100, ttl_ms, debt_version)` を返す。
pub(crate) fn record_batch_discount_rounding_debt(
    state: &AppState,
    ended: &BatchEncirclementDiscountState,
) -> Option<(u64, u64, u64)> {
    let key = (ended.season_id, ended.map_generation, ended.faction_id);
    if key.0 != state.current_season_id() || key.1 != state.map_generation.load(Ordering::Acquire) {
        return None;
    }
    let debt_key = (ended.user_id, key.0, key.1, key.2);
    let snapshot = {
        let _debt_guard = state.batch_discount_debt_lock.write();
        if ended.last_updated_at.elapsed() < BATCH_ROUNDING_DEBT_TTL {
            let paid_x100 = u64::from(ended.discounted_cost_sum).saturating_mul(100);
            let debt_x100 = ended.net_cost_x100_sum.saturating_sub(paid_x100).min(49);
            if debt_x100 > 0 {
                let updated = ended.last_updated_at.into_std();
                let mut entry = state
                    .batch_discount_rounding_debt
                    .entry(debt_key)
                    .or_insert((0, updated, 0));
                let same_active_gen = entry.0 > 0
                    && entry.2 > 0
                    && entry.1.elapsed() < BATCH_ROUNDING_DEBT_TTL;
                let (previous, next_updated, debt_gen) = if same_active_gen {
                    // 同一世代への逆順精算でも新しい端数の有効期限を縮めない
                    (entry.0, entry.1.max(updated), entry.2)
                } else {
                    // 新規登録または失効後の置換は新しい残高世代を採番する
                    let new_gen = state.batch_discount_debt_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    (0, updated, new_gen)
                };
                *entry = (previous.saturating_add(debt_x100), next_updated, debt_gen);
                drop(entry);
            }
        }
        let ver = state.batch_discount_debt_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let (debt, ttl_ms) = peek_batch_discount_rounding_debt_unlocked(
            state, ended.user_id, key.0, key.1, key.2,
        );
        (debt, ttl_ms, ver)
    };
    // バッチ終了後は残高 0 の場合も確定値として全タブへ通知し、クライアントの概算表示を解消する
    let payload = encode_batch_discount_debt_updated_event_from_snapshot(
        ended.user_id,
        key.0,
        key.1,
        key.2,
        snapshot.0,
        snapshot.1,
        snapshot.2,
        None,
    );
    state.send_event_to_user(ended.user_id, payload);
    Some(snapshot)
}

fn peek_batch_discount_rounding_debt_unlocked(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> (u64, u64) {
    let Some(entry) = state
        .batch_discount_rounding_debt
        .get(&(uid, season_id, map_gen, faction_id))
    else {
        return (0, 0);
    };
    let (debt, recorded_at, _) = *entry.value();
    let elapsed = recorded_at.elapsed();
    if elapsed >= BATCH_ROUNDING_DEBT_TTL {
        return (0, 0);
    }
    let ttl_ms = BATCH_ROUNDING_DEBT_TTL
        .saturating_sub(elapsed)
        .as_millis()
        .min(u64::MAX as u128) as u64;
    (debt, ttl_ms)
}

/// 残高・残り期限と順序づけ用のサーバー側版 `(debt_x100, ttl_ms, debt_version)` を原子的に取得する
pub(crate) fn peek_batch_discount_rounding_debt_snapshot(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> (u64, u64, u64) {
    let _debt_guard = state.batch_discount_debt_lock.read();
    let ver = state.batch_discount_debt_seq.load(Ordering::Acquire);
    let (debt, ttl_ms) =
        peek_batch_discount_rounding_debt_unlocked(state, uid, season_id, map_gen, faction_id);
    (debt, ttl_ms, ver)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn peek_batch_discount_rounding_debt_with_ttl_ms(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> (u64, u64) {
    let (debt, ttl_ms, _) =
        peek_batch_discount_rounding_debt_snapshot(state, uid, season_id, map_gen, faction_id);
    (debt, ttl_ms)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_batch_discount_debt_updated_event_from_snapshot(
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
    debt_x100: u64,
    ttl_ms: u64,
    debt_version: u64,
    batch_id: Option<u32>,
) -> Vec<u8> {
    let mut event = serde_json::json!({
        "type": "batch_discount_debt_updated",
        "user_id": uid,
        "faction_id": faction_id,
        "season_id": season_id,
        "map_generation": map_gen,
        "debt_x100": debt_x100,
        "ttl_ms": ttl_ms,
        "debt_version": debt_version,
    });
    if let Some(bid) = batch_id {
        if let Some(obj) = event.as_object_mut() {
            obj.insert("batch_id".to_string(), serde_json::json!(bid));
        }
    }
    crate::protocol::encode_event_json(&event.to_string())
}

pub(crate) fn notify_batch_discount_debt_updated_snapshot(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
    debt_x100: u64,
    ttl_ms: u64,
    debt_version: u64,
) {
    let payload = encode_batch_discount_debt_updated_event_from_snapshot(
        uid,
        season_id,
        map_gen,
        faction_id,
        debt_x100,
        ttl_ms,
        debt_version,
        None,
    );
    state.send_event_to_user(uid, payload);
}

pub(super) fn peek_batch_discount_rounding_debt_with_gen(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> (u64, u64) {
    let _debt_guard = state.batch_discount_debt_lock.read();
    let Some(entry) = state
        .batch_discount_rounding_debt
        .get(&(uid, season_id, map_gen, faction_id))
    else {
        return (0, 0);
    };
    let (debt, recorded_at, debt_gen) = *entry.value();
    if recorded_at.elapsed() >= BATCH_ROUNDING_DEBT_TTL {
        return (0, 0);
    }
    (debt, debt_gen)
}

pub(super) fn peek_batch_discount_rounding_debt(
    state: &AppState,
    uid: i64,
    season_id: i64,
    map_gen: u64,
    faction_id: u16,
) -> u64 {
    peek_batch_discount_rounding_debt_with_ttl_ms(state, uid, season_id, map_gen, faction_id).0
}

/// 現在のバッチ・シーズン・盤面世代・設定と一致しアイドル期限内のバッチ割引状態を返す
#[allow(clippy::too_many_arguments)]
pub(super) fn active_matching_batch_discount<'a>(
    batch_discount: Option<(u32, Option<&'a BatchEncirclementDiscountState>)>,
    season_id: i64,
    expected_map_gen: u64,
    uid: i64,
    my_faction_id: u16,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
) -> Option<&'a BatchEncirclementDiscountState> {
    let (batch_id, state_opt) = batch_discount?;
    state_opt.filter(|s| {
        !s.is_idle_expired(super::super::super::batch_log::BATCH_FLUSH_IDLE_TIMEOUT)
            && s.matches_context(
                batch_id,
                season_id,
                expected_map_gen,
                uid,
                my_faction_id,
                cost_cfg.encirclement_attack_discount_pct,
                rules_cfg.encirclement_capture_ticks,
            )
    })
}

/// 戦争中の敵領土に対してリアルタイム包囲攻撃ボーナスを評価し `eval.cost` を更新する
#[allow(clippy::too_many_arguments)]
pub(super) async fn resolve_attack_discount(
    state: &AppState,
    uid: i64,
    msg: ClientActionMsg,
    season_id: i64,
    expected_map_gen: u64,
    actor: &ActorFactionContext,
    eval: &mut EvaluatedAction,
    pre_enc_ticks: u8,
    preview: Option<EncirclementPreview>,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    mut batch_discount: Option<(u32, &mut Option<BatchEncirclementDiscountState>)>,
) -> Result<AttackDiscountOutcome, Vec<u8>> {
    // 単発時は最小 1 AP のため cost > 1 のみ判定、バッチ時は 1 AP マスも含めて加重合計の累積差分で計算する
    let eligible_for_attack_discount = if batch_discount.is_some() {
        eval.cost >= 1
    } else {
        eval.cost > 1
    };
    let can_have_encirclement_bonus = eval.kind == ActionKind::CaptureEnemyNormal
        && effective_encirclement_discount_pct(
            cost_cfg.encirclement_attack_discount_pct,
            pre_enc_ticks,
            rules_cfg.encirclement_capture_ticks,
        ) > 0;

    if !eligible_for_attack_discount || !can_have_encirclement_bonus {
        return Ok(AttackDiscountOutcome {
            cached_at_war: None,
            defender_ports_unchanged: false,
            pending_batch_discount_update: None,
        });
    }

    // 最大可能割引を適用しても AP 不足が確定する場合は、戦争 DB 照会・リアルタイム包囲 BFS を実行せず即座に弾く
    let max_enc_pct = cost_cfg.encirclement_attack_discount_pct;
    let min_possible_cost = if batch_discount.is_some() {
        let prev_state = active_matching_batch_discount(
            batch_discount.as_ref().map(|(bid, st)| (*bid, st.as_ref())),
            season_id,
            expected_map_gen,
            uid,
            actor.my_faction_id,
            cost_cfg,
            rules_cfg,
        );
        let prev_acc = prev_state.map_or_else(
            || AttackDiscountAccumulator {
                raw_cost_sum: 0,
                net_cost_x100_sum: peek_batch_discount_rounding_debt(
                    state,
                    uid,
                    season_id,
                    expected_map_gen,
                    actor.my_faction_id,
                ),
                discounted_cost_sum: 0,
            },
            |s| AttackDiscountAccumulator {
                raw_cost_sum: s.raw_cost_sum,
                net_cost_x100_sum: s.net_cost_x100_sum,
                discounted_cost_sum: s.discounted_cost_sum,
            },
        );
        // 非包囲・非戦争時は繰越端数が適用されず未割引コストで確定するため、eval.cost を上限とする
        prev_acc.preview_step(eval.cost, max_enc_pct).0.min(eval.cost)
    } else {
        apply_attack_discount(eval.cost, max_enc_pct)
    };
    if actor.current_ap < i64::from(min_possible_cost) {
        return Err(encode_action_result(
            STATUS_ERROR,
            actor.current_ap_wire,
            0,
            min_possible_cost,
            &format!(
                "APが不足しています（必要: 最低 {} AP / 保有: {} AP）",
                min_possible_cost, actor.current_ap
            ),
        ));
    }

    let target_fid = eval.target_faction;
    let enemy_fids = crate::db::wars::load_active_enemy_fids(&state.pool, season_id, target_fid)
        .await
        .map_err(|e| {
            tracing::error!("攻撃ボーナス判定用戦争状態の取得に失敗しました: {}", e);
            internal_error(actor.current_ap_wire)
        })?;
    if !enemy_fids.contains(&actor.my_faction_id) {
        return Ok(AttackDiscountOutcome {
            cached_at_war: Some(false),
            defender_ports_unchanged: false,
            pending_batch_discount_update: None,
        });
    }

    let mut defender_ports_unchanged = false;
    let enc_pct = if let Some(preview) = preview.filter(|p| {
        p.target == target_fid
            && p.is_current(state)
            && p.capture_ticks == rules_cfg.encirclement_capture_ticks
            && p.max_pct == cost_cfg.encirclement_attack_discount_pct
            && p.enemies == enemy_fids
    }) {
        defender_ports_unchanged = preview.ports_unchanged;
        preview.pct
    } else {
        evaluate_realtime_encirclement_discount(
            state,
            msg,
            season_id,
            expected_map_gen,
            target_fid,
            &enemy_fids,
            cost_cfg,
            rules_cfg,
            actor.current_ap_wire,
            &mut defender_ports_unchanged,
            None,
        )
        .await?
    };

    let mut pending_batch_discount_update: Option<BatchEncirclementDiscountState> = None;

    if enc_pct > 0 {
        if let Some((batch_id, state_opt)) = batch_discount.as_mut() {
            let batch_id = *batch_id;
            // 排他待ちや設定変更で期限切れ・不一致になった旧累積は、次の割引計算前に一度だけ精算する
            if state_opt.as_ref().is_some_and(|s| {
                s.is_idle_expired(super::super::super::batch_log::BATCH_FLUSH_IDLE_TIMEOUT)
                    || !s.matches_context(
                        batch_id,
                        season_id,
                        expected_map_gen,
                        uid,
                        actor.my_faction_id,
                        cost_cfg.encirclement_attack_discount_pct,
                        rules_cfg.encirclement_capture_ticks,
                    )
            }) {
                if let Some(ended) = state_opt.take() {
                    record_batch_discount_rounding_debt(state, &ended);
                }
            }
            let prev_state = active_matching_batch_discount(
                Some((batch_id, state_opt.as_ref())),
                season_id,
                expected_map_gen,
                uid,
                actor.my_faction_id,
                cost_cfg,
                rules_cfg,
            );
            let (carried_debt, carried_debt_generation, prev_acc) = match prev_state {
                None => {
                    let (debt, debt_gen) = peek_batch_discount_rounding_debt_with_gen(
                        state,
                        uid,
                        season_id,
                        expected_map_gen,
                        actor.my_faction_id,
                    );
                    (
                        debt,
                        debt_gen,
                        AttackDiscountAccumulator {
                            raw_cost_sum: 0,
                            net_cost_x100_sum: debt,
                            discounted_cost_sum: 0,
                        },
                    )
                }
                Some(s) => (
                    0,
                    0,
                    AttackDiscountAccumulator {
                        raw_cost_sum: s.raw_cost_sum,
                        net_cost_x100_sum: s.net_cost_x100_sum,
                        discounted_cost_sum: s.discounted_cost_sum,
                    },
                ),
            };
            let now_inst = tokio::time::Instant::now();
            let (started_at, next_step_count) = prev_state.map_or((now_inst, 1), |s| {
                (s.started_at, s.step_count.saturating_add(1))
            });
            let (step_cost, next_acc) = prev_acc.preview_step(eval.cost, enc_pct);
            eval.cost = step_cost;
            pending_batch_discount_update = Some(BatchEncirclementDiscountState {
                batch_id,
                season_id,
                map_generation: expected_map_gen,
                user_id: uid,
                faction_id: actor.my_faction_id,
                encirclement_discount_pct: cost_cfg.encirclement_attack_discount_pct,
                encirclement_capture_ticks: rules_cfg.encirclement_capture_ticks,
                raw_cost_sum: next_acc.raw_cost_sum,
                net_cost_x100_sum: next_acc.net_cost_x100_sum,
                carried_debt,
                carried_debt_generation,
                discounted_cost_sum: next_acc.discounted_cost_sum,
                started_at,
                last_updated_at: now_inst,
                step_count: next_step_count,
            });
        } else {
            eval.cost = apply_attack_discount(eval.cost, enc_pct);
        }
    }

    Ok(AttackDiscountOutcome {
        cached_at_war: Some(true),
        defender_ports_unchanged,
        pending_batch_discount_update,
    })
}

/// リアルタイム包囲診断を実行して割引率を返す（O(1) 非包囲短絡 + 発進港キャッシュ付き `spawn_blocking`）
#[allow(clippy::too_many_arguments)]
async fn evaluate_realtime_encirclement_discount(
    state: &AppState,
    msg: ClientActionMsg,
    season_id: i64,
    expected_map_gen: u64,
    target_fid: u16,
    enemy_fids: &std::collections::HashSet<u16>,
    cost_cfg: &CostConfig,
    rules_cfg: &GameRulesConfig,
    current_ap_wire: u32,
    defender_ports_unchanged: &mut bool,
    preview: Option<(
        tokio::sync::OwnedSemaphorePermit,
        &mut Vec<u16>,
        &mut u64,
        &mut Vec<(u16, u64)>,
    )>,
) -> Result<u8, Vec<u8>> {
    // 8近傍に中核・空き地・非交戦勢力が隣接していれば BFS や spawn_blocking を行わずに O(1) で非包囲確定
    let skip_bfs = {
        let board = state.board.read();
        is_obviously_not_encircled(
            &board,
            msg.x as usize,
            msg.y as usize,
            target_fid,
            enemy_fids,
        )
    };
    if skip_bfs {
        if let Some((_, _, out_global_ver, out_versions)) = preview {
            *out_global_ver = state
                .faction_port_seas_global_version
                .load(Ordering::Acquire);
            out_versions.clear();
        }
        return Ok(0);
    }

    // 参戦同盟による海上補給判定および同一敵同盟判定用に対象勢力と敵側の共同参戦支援情報を取得（非包囲短絡後のみ実行）
    let support = crate::db::support::for_faction_and_enemies(&state.pool, season_id, target_fid)
        .await
        .map_err(|e| {
            tracing::error!("包囲診断用参戦同盟情報の取得に失敗しました: {}", e);
            internal_error(current_ap_wire)
        })?;
    let support_opt = (!support.is_empty()).then_some(support);
    let port_factions =
        crate::board::collect_sea_supply_factions(target_fid, enemy_fids, support_opt.as_ref());

    // 1000x1000 盤面の包囲・発進港 BFS で Tokio 非同期ワーカーを塞がないようブロッキングプールへ逃がす
    let snapshot_global_ver = state
        .faction_port_seas_global_version
        .load(Ordering::Acquire);
    let cached_entries: Vec<(u16, u64, u64, Option<std::sync::Arc<std::collections::HashSet<(u16, u32)>>>)> =
        port_factions
            .iter()
            .map(|&fid| {
                let (gver, fver, cached) =
                    state.try_get_cached_faction_port_seas(season_id, expected_map_gen, fid);
                (fid, gver, fver, cached)
            })
            .collect();
    let snapshot_port_vers: Vec<(u16, u64)> = cached_entries
        .iter()
        .map(|&(fid, _, fver, _)| (fid, fver))
        .collect();
    let is_preview = preview.is_some();
    let preview_permit = preview.map(|(permit, ports, out_global_ver, out_versions)| {
        *ports = port_factions;
        *out_global_ver = snapshot_global_ver;
        *out_versions = snapshot_port_vers.clone();
        permit
    });
    let board_lock = std::sync::Arc::clone(&state.board);
    let enemy_fids_c = enemy_fids.clone();
    let target_x = msg.x as usize;
    let target_y = msg.y as usize;
    let capture_ticks = rules_cfg.encirclement_capture_ticks;

    #[cfg(test)]
    let _ = super::super::PREVIEW_SCANS.try_with(|n| {
        let (early, locked) = n.get();
        n.set((early + usize::from(is_preview), locked + usize::from(!is_preview)));
    });
    let (diag, built_entries) = tokio::task::spawn_blocking(move || {
        // 呼び出し側がキャンセルされても計算終了まで枠を保持する。
        let _permit = preview_permit;
        let board = board_lock.read();
        let mut newly_built: Vec<(u16, u64, u64, std::sync::Arc<std::collections::HashSet<(u16, u32)>>)> =
            Vec::new();
        let diag = inspect_cell_encirclement_with_port_seas(
            &board,
            target_x,
            target_y,
            target_fid,
            &enemy_fids_c,
            capture_ticks,
            |topo| {
                let mut resolve_one = |entry: &(
                    u16,
                    u64,
                    u64,
                    Option<std::sync::Arc<std::collections::HashSet<(u16, u32)>>>,
                )| {
                    let (fid, gver, fver, ref cached) = *entry;
                    if let Some(seas) = cached {
                        return std::sync::Arc::clone(seas);
                    }
                    let built = std::sync::Arc::new(
                        crate::board::collect_faction_port_seas_for_faction(
                            &board,
                            &topo.sea_region_id,
                            fid,
                        ),
                    );
                    newly_built.push((fid, gver, fver, std::sync::Arc::clone(&built)));
                    built
                };
                if cached_entries.len() == 1 {
                    return resolve_one(&cached_entries[0]);
                }
                let mut merged = std::collections::HashSet::new();
                for entry in &cached_entries {
                    merged.extend(resolve_one(entry).iter().copied());
                }
                std::sync::Arc::new(merged)
            },
            support_opt.as_ref(),
        );
        (diag, newly_built)
    })
    .await
    .map_err(|e| {
        tracing::error!("包囲診断タスク失敗: {}", e);
        internal_error(current_ap_wire)
    })?;

    if is_preview && !state.port_seas_versions_match(snapshot_global_ver, &snapshot_port_vers) {
        // 先読み中に発進港世代が進んだ場合は新しい盤面と古い港情報が混在し得るため破棄し、確定側で再計算させる
        return Err(Vec::new());
    }

    for (fid, port_global_ver, port_fid_ver, built) in built_entries {
        state.store_cached_faction_port_seas(
            season_id,
            expected_map_gen,
            fid,
            port_global_ver,
            port_fid_ver,
            built,
        );
    }

    *defender_ports_unchanged = diag.is_encircled || diag.has_sea_supply;
    if diag.is_encircled {
        Ok(effective_encirclement_discount_pct(
            cost_cfg.encirclement_attack_discount_pct,
            diag.ticks,
            rules_cfg.encirclement_capture_ticks,
        ))
    } else {
        Ok(0)
    }
}

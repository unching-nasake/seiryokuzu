//! `dev_mode` 限定のサーバー内戦略・戦術デバッグ Bot。
//!
//! 本番 (`SEIRYOKUZU_DEVMODE=0`) ではエンドポイント自体が登録されず、
//! DB スキーマ・プロトコル・本番 tick パイプラインに影響しない。

pub mod profile;
pub mod strategy;
pub mod tactics;

use profile::{ApPlanScope, DebugBotConfig, DebugBotMode};
use serde::Serialize;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;
use strategy::{
    apply_auto_paint_strategy_updates, can_diplomacy_declare, load_faction_ap_stats_in_tx,
    load_truce_remaining_in_tx, refresh_faction_ap_plans, run_dynamic_diplomacy_step,
    run_economy_actions_step, ApPlanRefreshInput, ApScale, BoardSummary, CessionBorderHint,
    StrategyStepReport,
};
use tactics::{run_tactical_step, TacticalPlan, TacticalStepReport};

use crate::state::AppState;

// TX確定後に全チャンクを公開し、補給状態の変更はバッチ単位で一度だけ通知する。
fn publish_tactical_board(state: &AppState, tactical_plan: &TacticalPlan) -> Option<u64> {
    let chunk_count = tactical_plan.cell_diffs.chunks(4000).len() as u64;
    let (start_ver, dev_ver) = {
        let mut board = state.board.write();
        let sv = if !tactical_plan.cell_diffs.is_empty() {
            let mut dirty_cids: Vec<usize> = tactical_plan
                .cell_diffs
                .iter()
                .map(|&(x, y, _)| board.chunk_id(x as usize, y as usize))
                .collect();
            dirty_cids.sort_unstable();
            dirty_cids.dedup();
            board.apply_cell_diffs_in_place(&tactical_plan.cell_diffs);
            board.apply_supply_tick_sync_in_place(&tactical_plan.supply);
            board.remove_encirclement_cleared_cells(&tactical_plan.supply.removed);
            board.apply_painter_diffs_in_place(&tactical_plan.painter_diffs, &[]);
            board.mark_index_dirty_ids(&dirty_cids);
            state.bump_encirclement_port_seas_version();
            Some(state.bump_board_version_n(chunk_count).0)
        } else {
            None
        };
        let dv = if !tactical_plan.dev_diffs.is_empty() {
            board.apply_development_diffs_in_place(&tactical_plan.dev_diffs, &[]);
            Some(state.bump_dev_version())
        } else {
            None
        };
        (sv, dv)
    };
    if let Some(sv) = start_ver {
        state.invalidate_encirclement_cache();
        state.invalidate_factions_only_cache();
        for (i, chunk) in tactical_plan.cell_diffs.chunks(4000).enumerate() {
            let ver = sv + i as u64;
            state.broadcast_diff_frame(crate::protocol::encode_cell_diff_batch(ver, chunk));
        }
        if tactical_plan.supply.changed() {
            state.broadcast_encirclement_changed();
        }
    }
    dev_ver
}

/// `POST /api/admin/debug/bot/step` のリクエスト（期待する盤面・フェーズ・Tick の照合用）
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct DebugBotStepRequest {
    pub expected_season_id: Option<i64>,
    pub entity_generation: Option<String>,
    pub expected_tick_number: Option<u32>,
    pub war_grudges: Vec<(i64, i64)>,
}

/// ステップ実行エラー（409 競合と 500 内部エラーを区別する）
#[derive(Debug)]
pub enum DebugBotStepError {
    Conflict(String),
    Internal(String),
}

impl std::fmt::Display for DebugBotStepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(msg) | Self::Internal(msg) => write!(f, "{msg}"),
        }
    }
}

/// `POST /api/admin/debug/bot/step` の実行結果サマリ
#[derive(Default, Debug, Serialize)]
pub struct DebugBotStepReport {
    pub mode: DebugBotMode,
    pub step: u64,
    pub diplomacy_ran: bool,
    pub strategy: StrategyStepReport,
    pub tactics: TacticalStepReport,
    pub tactical_actions: usize,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cession_hints: Vec<CessionBorderHint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adjacent_pairs: Vec<[u16; 2]>,
    pub unclaimed_land_hints: Vec<[u16; 2]>,
}

/// 1 ステップ分の戦略・外交・戦術塗りを実行する（後方互換ラッパー）。
#[cfg(test)]
pub async fn run_step(state: &AppState) -> Result<DebugBotStepReport, String> {
    run_step_checked(state, &DebugBotStepRequest::default())
        .await
        .map_err(|e| e.to_string())
}

/// 排他取得後にフェーズ・シーズン・盤面世代・Tick を照合してから 1 ステップ実行する。
/// 準備・凍結中や不一致の場合は盤面・AP・外交・Bot 進捗 (`step_count` / `rng` / `personalities` / `ap_plans`) を変更しない。
pub async fn run_step_checked(
    state: &AppState,
    req: &DebugBotStepRequest,
) -> Result<DebugBotStepReport, DebugBotStepError> {
    let (report, _econ_count) = run_step_checked_inner(state, req, None).await?;
    Ok(report)
}

#[cfg(test)]
pub(crate) struct StepTestHook {
    pub(crate) before_commit_entered: tokio::sync::Notify,
    pub(crate) before_commit_release: tokio::sync::Notify,
}

async fn run_step_checked_inner(
    state: &AppState,
    req: &DebugBotStepRequest,
    #[cfg(test)] hook: Option<&StepTestHook>,
    #[cfg(not(test))] _hook: Option<()>,
) -> Result<(DebugBotStepReport, usize), DebugBotStepError> {
    let started = Instant::now();
    let _action_guard = state.action_mutex.lock().await;

    // 排他取得後にフェーズ・シーズンを確認
    if state.current_phase() != crate::season::SeasonPhase::Active {
        return Err(DebugBotStepError::Conflict(
            "開催フェーズ中でないため Bot ステップを実行できません".to_string(),
        ));
    }
    let season_id = state.current_season_id();
    if let Some(exp_sid) = req.expected_season_id {
        if exp_sid != season_id {
            return Err(DebugBotStepError::Conflict(format!(
                "シーズンが一致しません (expected={exp_sid}, actual={season_id})"
            )));
        }
    }
    if let Some(exp_tick) = req.expected_tick_number {
        let cur_tick = state.tick_number_at(chrono::Utc::now());
        if cur_tick != exp_tick {
            return Err(DebugBotStepError::Conflict(format!(
                "Tick が一致しません (expected={exp_tick}, actual={cur_tick})"
            )));
        }
    }

    let mut tx = crate::db::begin_immediate(&state.pool)
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot TX開始失敗: {e}")))?;

    let cur_gen = state
        .current_entity_generation_in_executor(&mut *tx)
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 盤面世代取得失敗: {e}")))?;
    if let Some(ref exp_gen) = req.entity_generation {
        if cur_gen != *exp_gen {
            return Err(DebugBotStepError::Conflict(
                "盤面世代が変更されたため Bot ステップを中止しました".to_string(),
            ));
        }
    }

    let (config, config_generation, mut rng, mut personalities, mut ap_plans, next_step, current_scope) = {
        let rt = state.debug_bot.lock();
        if !rt.config.mode.strategy_enabled() {
            return Ok((
                DebugBotStepReport {
                    mode: rt.config.mode,
                    step: rt.step_count,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    ..Default::default()
                },
                0,
            ));
        }
        let scope = ApPlanScope {
            season_id,
            entity_generation: cur_gen,
            config_generation: rt.config_generation,
        };
        // シーズンID・永続盤面世代・Bot設定世代が一致する場合のみ旧 AP 計画を引き継ぐ
        let scoped_plans = if rt.ap_plan_scope.as_ref() == Some(&scope) {
            rt.ap_plans.clone()
        } else {
            HashMap::new()
        };
        let scoped_personalities = if rt.ap_plan_scope.as_ref().is_some_and(|prev| {
            prev.season_id == scope.season_id && prev.entity_generation == scope.entity_generation
        }) || rt.ap_plan_scope.is_none()
        {
            rt.personalities.clone()
        } else {
            HashMap::new()
        };
        (
            rt.config.clone(),
            rt.config_generation,
            rt.rng.clone(),
            scoped_personalities,
            scoped_plans,
            rt.step_count.saturating_add(1),
            scope,
        )
    };
    let step = next_step;
    let ap_scale = ApScale::from_state(state);

    // 盤面の 1 パス軽量要約（read ロックは即解放する）
    let summary = {
        let board = state.board.read();
        BoardSummary::from_board(&board)
    };

    // アクティブな WS 接続を持つログイン中ユーザー（人間操作中）は Bot 操作対象から除外する
    let online_user_ids: HashSet<i64> = state.current_online_user_ids().into_iter().collect();
    let human_fids: HashSet<i64> = if online_user_ids.is_empty() {
        HashSet::new()
    } else {
        let leader_rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT id, leader_user_id FROM factions
             WHERE season_id = ? AND is_extinct = 0 AND leader_user_id > 0",
        )
        .bind(season_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 勢力リーダー取得失敗: {e}")))?;
        leader_rows
            .into_iter()
            .filter_map(|(fid, leader_uid)| online_user_ids.contains(&leader_uid).then_some(fid))
            .collect()
    };

    // 生存勢力すべてに決定論的な性格プロファイルを割り当て
    let mut alive_fids: Vec<i64> = summary.territory.keys().map(|&f| i64::from(f)).collect();
    alive_fids.sort_unstable();
    for fid in alive_fids {
        personalities
            .entry(fid)
            .or_insert_with(|| profile::BotPersonality::from_index(rng.gen_range(4)));
    }

    let mut strategy_report = StrategyStepReport::default();
    let diplomacy_ran = config.mode.diplomacy_enabled()
        && config.diplomacy_interval_steps > 0
        && step % config.diplomacy_interval_steps == 0;

    // 経済計算キャッシュ（入力不変なら再利用し、不要な再計算を避ける）
    let mut dip = load_step_diplomacy_snapshot_in_tx(&mut tx, season_id)
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 経済入力取得失敗: {e}")))?;
    let mut faction_ap_stats = load_faction_ap_stats_in_tx(&mut tx, &online_user_ids)
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot AP集計取得失敗: {e}")))?;
    let mut econ_cache = StepEconomyCache::new();

    let diplomacy_effects = if diplomacy_ran {
        let econ_for_diplomacy = econ_cache.get_or_compute(state, &dip.wars_u16, &dip.prot_u16);
        run_dynamic_diplomacy_step(
            state,
            &mut tx,
            season_id,
            step,
            &summary,
            econ_for_diplomacy,
            &dip.faction_points_i64,
            &ap_scale,
            &faction_ap_stats,
            &mut ap_plans,
            &config,
            &personalities,
            &mut rng,
            &req.war_grudges,
            &human_fids,
            &mut strategy_report,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 外交ステップ失敗: {e}")))?
    } else {
        strategy::DiplomacyPostCommitEffects::default()
    };

    // 外交が実行された場合は最新の戦争・保護国・同盟・不可侵・ポイント状態を再取得する
    if diplomacy_ran {
        dip = load_step_diplomacy_snapshot_in_tx(&mut tx, season_id)
            .await
            .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 戦争/保護国再取得失敗: {e}")))?;
    }

    let need_refill_economy =
        !dip.active_wars.is_empty() && state.current_game_rules().point_ap_distribution_cost > 0;
    let need_tactics_economy =
        config.mode.tactics_enabled() && config.max_tactical_actions_per_step > 0;
    let economy_effects = if need_refill_economy {
        let econ_for_refill = econ_cache.get_or_compute(state, &dip.wars_u16, &dip.prot_u16);
        run_economy_actions_step(
            state,
            &mut tx,
            season_id,
            &summary,
            &dip.active_wars,
            econ_for_refill,
            &human_fids,
            &mut rng,
            &mut strategy_report,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 経済アクション失敗: {e}")))?
    } else {
        strategy::DiplomacyPostCommitEffects::default()
    };

    if !economy_effects.ap_synced_users.is_empty() {
        faction_ap_stats = load_faction_ap_stats_in_tx(&mut tx, &online_user_ids)
            .await
            .map_err(|e| DebugBotStepError::Internal(format!("debug_bot AP再集計取得失敗: {e}")))?;
    }

    let rules_cfg = state.current_game_rules();
    let need_plan_economy = can_diplomacy_declare(&config);
    let econ_for_plan = if need_plan_economy || need_tactics_economy {
        Some(econ_cache.get_or_compute(state, &dip.wars_u16, &dip.prot_u16))
    } else {
        None
    };
    refresh_faction_ap_plans(
        &ApPlanRefreshInput {
            step,
            summary: &summary,
            active_wars: &dip.active_wars,
            truce_remaining: &dip.truce_remaining,
            alliance_of: &dip.alliance_of,
            alliance_members: &dip.alliance_members,
            suzerain_of: &dip.suzerain_of,
            protected_fids: &dip.protected_fids,
            human_fids: &human_fids,
            economy_by_fid: econ_for_plan,
            faction_points: &dip.faction_points_i64,
            faction_ap_stats: &faction_ap_stats,
            ap_scale: &ap_scale,
            rules: &rules_cfg,
            config: &config,
            personalities: &personalities,
        },
        &mut ap_plans,
        &mut rng,
        &mut strategy_report,
    );

    strategy_report.strategy_updates = apply_auto_paint_strategy_updates(
        &mut tx,
        step,
        &summary,
        &personalities,
        &dip.active_wars,
        &dip.subjects_of_i64,
        &ap_plans,
        econ_for_plan,
        &dip.faction_points_i64,
        &online_user_ids,
        ap_scale.eff_max_ap,
    )
    .await
    .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 自動塗り方針更新失敗: {e}")))?;

    let defense_supply = if strategy_report.defense_started {
        crate::api::plan_alliance_supply(state, &mut tx, season_id).await
            .map_err(|e| DebugBotStepError::Internal(format!("同盟防衛の補給同期失敗: {e}")))?
    } else { None };
    let tactical_plan = if need_tactics_economy {
        let econ_for_tactics = econ_cache.get_or_compute(state, &dip.wars_u16, &dip.prot_u16);
        run_tactical_step(
            state,
            &mut tx,
            season_id,
            &summary,
            &dip.active_wars,
            &dip.subjects_of_u16,
            econ_for_tactics,
            &dip.faction_points_u16,
            &ap_plans,
            &online_user_ids,
            &config,
            &personalities,
            &mut rng,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 戦術ステップ失敗: {e}")))?
    } else {
        TacticalPlan::default()
    };

    #[cfg(test)]
    if let Some(h) = hook {
        h.before_commit_entered.notify_one();
        h.before_commit_release.notified().await;
    }

    // 進行中に Bot 設定が変更された場合は、旧設定による DB 書込み・計画復活を中止する
    if state.debug_bot.lock().config_generation != config_generation {
        return Err(DebugBotStepError::Conflict(
            "Bot設定が変更されたためステップを中止しました".to_string(),
        ));
    }

    // コミット直前に人間プレイヤーの新規接続を再照合し、候補選定後に接続した本人への上書きを防ぐ
    let online_at_commit: HashSet<i64> = state.current_online_user_ids().into_iter().collect();
    if online_at_commit.iter().any(|uid| !online_user_ids.contains(uid)) {
        drop(tx);
        return Err(DebugBotStepError::Conflict(
            "ステップ実行中に人間プレイヤーが接続したため Bot 書き込みを中止しました".to_string(),
        ));
    }

    tx.commit()
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot TXコミット失敗: {e}")))?;

    crate::api::publish_alliance_supply(state, defense_supply);
    // TX コミット後にのみ、同一の盤面ライトロック内で盤面・塗り主・開発度・版を更新し、解放後に WS 配信する
    if !tactical_plan.cell_diffs.is_empty() || !tactical_plan.dev_diffs.is_empty() {
        let dev_ver = publish_tactical_board(state, &tactical_plan);
        if let Some(dv) = dev_ver {
            state.clear_dev_snapshot_cache();
            state.invalidate_factions_only_cache();
            state.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dv, &tactical_plan.dev_diffs));
            for &fid in &tactical_plan.updated_dev_factions {
                let mut affected = vec![i64::from(fid)];
                if rules_cfg.protectorate_point_tribute_pct > 0 {
                    affected.extend(dip.suzerain_of.get(&i64::from(fid)).copied());
                }
                let ev = serde_json::json!({
                    "type": "faction_points_updated",
                    "faction_id": fid,
                    "affected_faction_ids": affected,
                });
                state.broadcast_event_frame(crate::protocol::encode_event_json(&ev.to_string()));
            }
        }
    }

    // AP均等配布が実行された場合は AP 同期・ポイント更新通知とキャッシュ失効を行う。
    // 同一ステップの戦術処理で AP がさらに変化したユーザーは中間残高を送らず最終残高のみ同期する。
    if !economy_effects.refilled_factions.is_empty() {
        let tactical_ap_users: HashSet<i64> = tactical_plan
            .updated_user_aps
            .iter()
            .map(|&(uid, _)| uid)
            .collect();
        let ap_ver = state.next_global_ap_version();
        state.invalidate_factions_cache();
        for &(uid, next_ap) in &economy_effects.ap_synced_users {
            if tactical_ap_users.contains(&uid) {
                continue;
            }
            let ev = serde_json::json!({
                "type": "ap_synced",
                "ap": next_ap,
                "ap_version": ap_ver,
            });
            state.send_event_to_user(uid, crate::protocol::encode_event_json(&ev.to_string()));
        }
        for &fid in &economy_effects.refilled_factions {
            let ev = serde_json::json!({
                "type": "faction_points_updated",
                "faction_id": fid,
                "affected_faction_ids": [fid],
            });
            state.broadcast_event_frame(crate::protocol::encode_event_json(&ev.to_string()));
        }
    }
    if !economy_effects.refilled_factions.is_empty() || !tactical_plan.cell_diffs.is_empty() {
        state.broadcast_event_frame(crate::protocol::encode_event_json(
            r#"{"type":"public_log_updated"}"#,
        ));
    }

    // AP を消費した本人の AP 版を更新し、既存 ap_granted イベントで残高を同期する
    for &(uid, next_ap) in &tactical_plan.updated_user_aps {
        let ap_version = state.next_user_ap_version(uid);
        let ap_event = serde_json::json!({
            "type": "ap_granted",
            "ap": next_ap,
            "ap_version": ap_version,
            "mode": "set",
            "delta": Option::<i64>::None,
            "applied_delta": Option::<i64>::None,
        });
        state.send_event_to_user(
            uid,
            crate::protocol::encode_event_json(&ap_event.to_string()),
        );
    }

    // 外交変更があった場合は公開外交キャッシュを失効させ、既存イベントで再取得を促す
    let alliance_changed = strategy_report.alliances_formed > 0
        || strategy_report.alliances_joined > 0
        || strategy_report.alliances_left > 0
        || strategy_report.alliances_transferred > 0
        || strategy_report.alliances_kicked > 0;
    let protectorate_changed = strategy_report.protectorates_formed > 0
        || strategy_report.protectorates_released > 0
        || strategy_report.protectorate_revolts > 0;
    let war_or_ceasefire_changed = strategy_report.wars_declared > 0
        || strategy_report.ally_joins > 0
        || strategy_report.ceasefires_scheduled > 0
        || strategy_report.ceasefires_proposed > 0
        || strategy_report.ceasefires_rejected > 0
        || strategy_report.campaign_ceasefires_scheduled > 0
        || strategy_report.alliances_formed > 0
        || strategy_report.alliances_joined > 0
        || strategy_report.protectorate_revolts > 0;
    if war_or_ceasefire_changed || alliance_changed || protectorate_changed {
        state.invalidate_diplomacy_cache();
        if war_or_ceasefire_changed {
            state.broadcast_event_frame(crate::protocol::encode_event_json(
                r#"{"type":"campaign_changed"}"#,
            ));
        }
        if alliance_changed {
            state.broadcast_event_frame(crate::protocol::encode_event_json(
                &serde_json::json!({"type":"alliance_changed",
                    "protection_broken_faction_ids":strategy_report.defense_broken}).to_string(),
            ));
        }
        if protectorate_changed {
            state.broadcast_event_frame(crate::protocol::encode_event_json(
                r#"{"type":"protectorate_changed"}"#,
            ));
        }
    }

    // 停戦再提案待機・盟主交代／除名通知は TX コミット成功後にのみ反映する
    let now_inst = Instant::now();
    for (from_fid, to_fid) in diplomacy_effects.rejected_individual_cooldowns {
        state
            .ceasefire_reject_cooldown
            .insert((from_fid, to_fid), now_inst);
    }
    for (from_fid, to_fid) in diplomacy_effects.accepted_individual_cooldowns {
        state.ceasefire_reject_cooldown.remove(&(from_fid, to_fid));
        state.ceasefire_reject_cooldown.remove(&(to_fid, from_fid));
        state
            .ceasefire_accept_cooldown
            .insert((from_fid.min(to_fid), from_fid.max(to_fid)), now_inst);
    }
    for (war_id, sender_rep, recipient_rep) in diplomacy_effects.rejected_campaign_cooldowns {
        state
            .campaign_ceasefire_reject_cooldown
            .insert((war_id, sender_rep, recipient_rep), now_inst);
    }
    for (uids, title, body) in diplomacy_effects.alliance_notices {
        let ev = serde_json::json!({
            "type": "alliance_notice",
            "title": title,
            "message": body,
        });
        state.send_event_to_users(&uids, crate::protocol::encode_event_json(&ev.to_string()));
    }
    for (recipients, body) in diplomacy_effects.alliance_join_notices {
        for (uid, notif_id) in recipients {
            let ev = serde_json::json!({
                "type": "alliance_notice",
                "title": "同盟加盟",
                "message": body,
                "server_id": notif_id,
            });
            state.send_event_to_user(uid, crate::protocol::encode_event_json(&ev.to_string()));
        }
    }

    // 乱数・性格マップ・AP 計画・ステップ番号は TX コミット成功後かつ設定世代一致時のみ進める
    {
        let mut rt = state.debug_bot.lock();
        if rt.config_generation == config_generation {
            rt.step_count = step;
            rt.rng = rng;
            rt.personalities = personalities;
            rt.ap_plans = ap_plans;
            rt.ap_plan_scope = Some(current_scope);
        }
    }

    let tactical_actions = tactical_plan.report.actions_applied;
    let cession_hints = if config.mode.diplomacy_enabled() {
        summary.build_cession_hints()
    } else {
        Vec::new()
    };
    let adjacent_pairs = if config.mode.diplomacy_enabled() {
        summary.build_adjacent_pairs()
    } else {
        Vec::new()
    };
    // 同じステップの戦術確定で占有された座標は建国候補から除外する
    let occupied_this_step: HashSet<(u16, u16)> = tactical_plan
        .cell_diffs
        .iter()
        .filter(|(_, _, cell)| cell.faction_id != 0)
        .map(|&(x, y, _)| (x, y))
        .collect();
    let unclaimed_land_hints = if config.mode.diplomacy_enabled() {
        summary
            .build_unclaimed_land_hints()
            .into_iter()
            .filter(|&[x, y]| !occupied_this_step.contains(&(x, y)))
            .collect()
    } else {
        Vec::new()
    };
    Ok((
        DebugBotStepReport {
            mode: config.mode,
            step,
            diplomacy_ran,
            strategy: strategy_report,
            tactics: tactical_plan.report,
            tactical_actions,
            elapsed_ms: started.elapsed().as_millis() as u64,
            cession_hints,
            adjacent_pairs,
            unclaimed_land_hints,
        },
        econ_cache.computed_count,
    ))
}

/// 1 ステップ内で外交・AP均等配布判定・戦術が経済計算結果を共有する軽量キャッシュ。
/// 戦争・保護関係が同一であれば再計算せず、変更があった場合のみ再計算する。
struct StepEconomyCache {
    computed_count: usize,
    last_wars: HashSet<(u16, u16)>,
    last_protectorates: Vec<(u16, u16)>,
    result: HashMap<u16, crate::board::FactionEconomySnapshot>,
}

impl StepEconomyCache {
    fn new() -> Self {
        Self {
            computed_count: 0,
            last_wars: HashSet::new(),
            last_protectorates: Vec::new(),
            result: HashMap::new(),
        }
    }

    fn get_or_compute(
        &mut self,
        state: &AppState,
        wars: &HashSet<(u16, u16)>,
        protectorates: &[(u16, u16)],
    ) -> &HashMap<u16, crate::board::FactionEconomySnapshot> {
        if self.computed_count > 0
            && self.last_wars == *wars
            && self.last_protectorates.as_slice() == protectorates
        {
            return &self.result;
        }
        let cost_cfg = state.current_cost_config();
        let rules_cfg = state.current_game_rules();
        let board = state.board.read();
        self.result = crate::board::compute_all_factions_economy(
            &board,
            wars,
            protectorates,
            &cost_cfg,
            &rules_cfg,
        );
        self.last_wars = wars.clone();
        self.last_protectorates = protectorates.to_vec();
        self.computed_count += 1;
        &self.result
    }
}

struct BotStepDiplomacySnapshot {
    active_wars: HashSet<(i64, i64)>,
    subjects_of_i64: HashMap<i64, Vec<i64>>,
    subjects_of_u16: HashMap<u16, Vec<u16>>,
    wars_u16: HashSet<(u16, u16)>,
    prot_u16: Vec<(u16, u16)>,
    faction_points_i64: HashMap<i64, i64>,
    faction_points_u16: HashMap<u16, i64>,
    alliance_of: HashMap<i64, i64>,
    alliance_members: BTreeMap<i64, Vec<i64>>,
    suzerain_of: HashMap<i64, i64>,
    protected_fids: HashSet<i64>,
    truce_remaining: HashMap<(i64, i64), i64>,
}

async fn load_step_diplomacy_snapshot_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<BotStepDiplomacySnapshot, sqlx::Error> {
    let war_rows = sqlx::query(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut active_wars: HashSet<(i64, i64)> = HashSet::with_capacity(war_rows.len());
    let mut wars_u16: HashSet<(u16, u16)> = HashSet::with_capacity(war_rows.len());
    for r in war_rows {
        let a: i64 = r.get("faction_a");
        let b: i64 = r.get("faction_b");
        active_wars.insert((a.min(b), a.max(b)));
        if let (Ok(au), Ok(bu)) = (u16::try_from(a), u16::try_from(b)) {
            wars_u16.insert(crate::board::war_pair_u16(au, bu));
        }
    }

    let prot_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut subjects_of_i64: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut subjects_of_u16: HashMap<u16, Vec<u16>> = HashMap::new();
    let mut suzerain_of: HashMap<i64, i64> = HashMap::new();
    let mut prot_u16: Vec<(u16, u16)> = Vec::with_capacity(prot_rows.len());
    for (suz, sub) in prot_rows {
        suzerain_of.insert(sub, suz);
        subjects_of_i64.entry(suz).or_default().push(sub);
        if let (Ok(suz_u16), Ok(sub_u16)) = (u16::try_from(suz), u16::try_from(sub)) {
            subjects_of_u16.entry(suz_u16).or_default().push(sub_u16);
            prot_u16.push((suz_u16, sub_u16));
        }
    }
    prot_u16.sort_unstable();

    let faction_rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT id, points, protection_remaining_ticks
         FROM factions WHERE season_id = ? AND is_extinct = 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut faction_points_i64: HashMap<i64, i64> = HashMap::with_capacity(faction_rows.len());
    let mut faction_points_u16: HashMap<u16, i64> = HashMap::with_capacity(faction_rows.len());
    let mut protected_fids: HashSet<i64> = HashSet::new();
    for (fid, pts, prot) in faction_rows {
        faction_points_i64.insert(fid, pts);
        if let Ok(fu) = u16::try_from(fid) {
            faction_points_u16.insert(fu, pts);
        }
        if prot > 0 {
            protected_fids.insert(fid);
        }
    }

    let ally_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT a.id, m.faction_id
         FROM alliances a
         JOIN alliance_members m ON m.alliance_id = a.id
         WHERE a.season_id = ?
         ORDER BY a.id ASC, m.designated DESC, m.id ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut alliance_of: HashMap<i64, i64> = HashMap::new();
    let mut alliance_members: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (aid, fid) in ally_rows {
        alliance_of.insert(fid, aid);
        alliance_members.entry(aid).or_default().push(fid);
    }

    let truce_remaining = load_truce_remaining_in_tx(&mut **tx, season_id).await?;

    Ok(BotStepDiplomacySnapshot {
        active_wars,
        subjects_of_i64,
        subjects_of_u16,
        wars_u16,
        prot_u16,
        faction_points_i64,
        faction_points_u16,
        alliance_of,
        alliance_members,
        suzerain_of,
        protected_fids,
        truce_remaining,
    })
}

pub fn update_config(state: &AppState, config: DebugBotConfig) -> DebugBotConfig {
    let mut rt = state.debug_bot.lock();
    rt.configure(config);
    rt.config.clone()
}

#[cfg(test)]
#[cfg(test)]
mod tests;

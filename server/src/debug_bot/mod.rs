//! `dev_mode` 限定のサーバー内戦略・戦術デバッグ Bot。
//!
//! 本番 (`SEIRYOKUZU_DEVMODE=0`) ではエンドポイント自体が登録されず、
//! DB スキーマ・プロトコル・本番 tick パイプラインに影響しない。

pub mod profile;
pub mod strategy;
pub mod tactics;

use profile::{DebugBotConfig, DebugBotMode};
use serde::Serialize;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use strategy::{
    apply_auto_paint_strategy_updates, run_dynamic_diplomacy_step, run_economy_actions_step,
    BoardSummary, CessionBorderHint, StrategyStepReport,
};
use tactics::{run_tactical_step, TacticalPlan, TacticalStepReport};

use crate::state::AppState;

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
/// 準備・凍結中や不一致の場合は盤面・AP・外交・Bot 進捗 (`step_count` / `rng` / `personalities`) を変更しない。
pub async fn run_step_checked(
    state: &AppState,
    req: &DebugBotStepRequest,
) -> Result<DebugBotStepReport, DebugBotStepError> {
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

    if let Some(ref exp_gen) = req.entity_generation {
        let cur_gen = state
            .current_entity_generation_in_executor(&mut *tx)
            .await
            .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 盤面世代取得失敗: {e}")))?;
        if cur_gen != *exp_gen {
            return Err(DebugBotStepError::Conflict(
                "盤面世代が変更されたため Bot ステップを中止しました".to_string(),
            ));
        }
    }

    let (config, mut rng, mut personalities, next_step) = {
        let rt = state.debug_bot.lock();
        if !rt.config.mode.strategy_enabled() {
            return Ok(DebugBotStepReport {
                mode: rt.config.mode,
                step: rt.step_count,
                elapsed_ms: started.elapsed().as_millis() as u64,
                ..Default::default()
            });
        }
        (
            rt.config.clone(),
            rt.rng.clone(),
            rt.personalities.clone(),
            rt.step_count.saturating_add(1),
        )
    };
    let step = next_step;
    let max_ap = state.current_ap_config().max_ap as i64;

    // 盤面の 1 パス軽量要約（read ロックは即解放する）
    let summary = {
        let board = state.board.read();
        BoardSummary::from_board(&board)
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
    let diplomacy_ran = config.mode.diplomacy_enabled() && step % config.diplomacy_interval_steps == 0;

    // 経済計算キャッシュ（入力不変なら再利用し、外交・戦術・AP均等配布判定のいずれにも不要なら計算しない）
    let (mut active_wars, mut subjects_of_i64, mut subjects_of_u16, mut wars_u16, mut prot_u16, faction_points_i64, mut faction_points_u16) =
        load_diplomacy_and_points_in_tx(&mut tx, season_id)
            .await
            .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 経済入力取得失敗: {e}")))?;
    let mut econ_cache = StepEconomyCache::new();

    let diplomacy_effects = if diplomacy_ran {
        let econ_for_diplomacy = econ_cache.get_or_compute(state, &wars_u16, &prot_u16);
        run_dynamic_diplomacy_step(
            state,
            &mut tx,
            season_id,
            &summary,
            econ_for_diplomacy,
            &faction_points_i64,
            &config,
            &personalities,
            &mut rng,
            &req.war_grudges,
            &mut strategy_report,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 外交ステップ失敗: {e}")))?
    } else {
        strategy::DiplomacyPostCommitEffects::default()
    };

    // 外交が実行された場合は最新の戦争・保護国・ポイント状態を再取得する
    if diplomacy_ran {
        let reloaded = load_diplomacy_and_points_in_tx(&mut tx, season_id)
            .await
            .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 戦争/保護国再取得失敗: {e}")))?;
        active_wars = reloaded.0;
        subjects_of_i64 = reloaded.1;
        subjects_of_u16 = reloaded.2;
        wars_u16 = reloaded.3;
        prot_u16 = reloaded.4;
        faction_points_u16 = reloaded.6;
    }

    let need_refill_economy =
        !active_wars.is_empty() && state.current_game_rules().point_ap_distribution_cost > 0;
    let need_tactics_economy =
        config.mode.tactics_enabled() && config.max_tactical_actions_per_step > 0;
    let economy_effects = if need_refill_economy {
        let econ_for_refill = econ_cache.get_or_compute(state, &wars_u16, &prot_u16);
        run_economy_actions_step(
            state,
            &mut tx,
            season_id,
            &summary,
            &active_wars,
            econ_for_refill,
            &mut rng,
            &mut strategy_report,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 経済アクション失敗: {e}")))?
    } else {
        strategy::DiplomacyPostCommitEffects::default()
    };

    strategy_report.strategy_updates = apply_auto_paint_strategy_updates(
        &mut tx,
        &summary,
        &personalities,
        &active_wars,
        &subjects_of_i64,
        max_ap,
        &mut rng,
    )
    .await
    .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 自動塗り方針更新失敗: {e}")))?;

    let tactical_plan = if need_tactics_economy {
        let econ_for_tactics = econ_cache.get_or_compute(state, &wars_u16, &prot_u16);
        run_tactical_step(
            state,
            &mut tx,
            season_id,
            &summary,
            &active_wars,
            &subjects_of_u16,
            econ_for_tactics,
            &faction_points_u16,
            &config,
            &personalities,
            &mut rng,
        )
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot 戦術ステップ失敗: {e}")))?
    } else {
        TacticalPlan::default()
    };

    tx.commit()
        .await
        .map_err(|e| DebugBotStepError::Internal(format!("debug_bot TXコミット失敗: {e}")))?;

    // TX コミット後にのみ、同一の盤面ライトロック内で盤面・塗り主・開発度・版を更新し、解放後に WS 配信する
    if !tactical_plan.cell_diffs.is_empty() || !tactical_plan.dev_diffs.is_empty() {
        let chunk_count = tactical_plan.cell_diffs.chunks(4000).len() as u64;
        let (start_ver, dev_ver) = {
            let mut board = state.board.write();
            let sv = if !tactical_plan.cell_diffs.is_empty() {
                board.apply_cell_diffs_in_place(&tactical_plan.cell_diffs);
                board.apply_painter_diffs_in_place(&tactical_plan.painter_diffs, &[]);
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
            for (i, chunk) in tactical_plan.cell_diffs.chunks(4000).enumerate() {
                let ver = sv + i as u64;
                state.broadcast_diff_frame(crate::protocol::encode_cell_diff_batch(ver, chunk));
            }
        }
        if let Some(dv) = dev_ver {
            state.clear_dev_snapshot_cache();
            state.invalidate_factions_only_cache();
            for chunk in tactical_plan.dev_diffs.chunks(4000) {
                state.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dv, chunk));
            }
            for &fid in &tactical_plan.updated_dev_factions {
                let ev = serde_json::json!({
                    "type": "faction_points_updated",
                    "faction_id": fid,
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
            });
            state.broadcast_event_frame(crate::protocol::encode_event_json(&ev.to_string()));
        }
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
                r#"{"type":"alliance_changed"}"#,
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
    for (war_id, sender_rep) in diplomacy_effects.rejected_campaign_cooldowns {
        state
            .campaign_ceasefire_reject_cooldown
            .insert((war_id, sender_rep), now_inst);
    }
    for (uids, title, body) in diplomacy_effects.alliance_notices {
        let ev = serde_json::json!({
            "type": "alliance_notice",
            "title": title,
            "message": body,
        });
        state.send_event_to_users(&uids, crate::protocol::encode_event_json(&ev.to_string()));
    }

    // 乱数・性格マップ・ステップ番号は TX コミット成功後にだけ進める
    {
        let mut rt = state.debug_bot.lock();
        rt.step_count = step;
        rt.rng = rng;
        rt.personalities = personalities;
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
    Ok(DebugBotStepReport {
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
    })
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

type BotDiplomacyPointsSnapshot = (
    HashSet<(i64, i64)>,
    HashMap<i64, Vec<i64>>,
    HashMap<u16, Vec<u16>>,
    HashSet<(u16, u16)>,
    Vec<(u16, u16)>,
    HashMap<i64, i64>,
    HashMap<u16, i64>,
);

async fn load_diplomacy_and_points_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<BotDiplomacyPointsSnapshot, sqlx::Error> {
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
    let mut prot_u16: Vec<(u16, u16)> = Vec::with_capacity(prot_rows.len());
    for (suz, sub) in prot_rows {
        subjects_of_i64.entry(suz).or_default().push(sub);
        if let (Ok(suz_u16), Ok(sub_u16)) = (u16::try_from(suz), u16::try_from(sub)) {
            subjects_of_u16.entry(suz_u16).or_default().push(sub_u16);
            prot_u16.push((suz_u16, sub_u16));
        }
    }

    prot_u16.sort_unstable();

    let point_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT id, points FROM factions WHERE season_id = ? AND is_extinct = 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut faction_points_i64: HashMap<i64, i64> = HashMap::with_capacity(point_rows.len());
    let mut faction_points_u16: HashMap<u16, i64> = HashMap::with_capacity(point_rows.len());
    for (fid, pts) in point_rows {
        faction_points_i64.insert(fid, pts);
        if let Ok(fu) = u16::try_from(fid) {
            faction_points_u16.insert(fu, pts);
        }
    }

    Ok((
        active_wars,
        subjects_of_i64,
        subjects_of_u16,
        wars_u16,
        prot_u16,
        faction_points_i64,
        faction_points_u16,
    ))
}

pub fn update_config(state: &AppState, config: DebugBotConfig) -> DebugBotConfig {
    let mut rt = state.debug_bot.lock();
    rt.configure(config);
    rt.config.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Board;
    use crate::config::Config;
    use crate::db;
    use crate::map_gen::MapGenParams;
    use std::path::PathBuf;

    async fn setup_test_state() -> AppState {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100 陸地盤面で勢力 1 (左半分) と勢力 2 (右半分) を隣接配置
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for y in 0..100 {
            for x in 0..100 {
                let cell = &mut board.cells[y * 100 + x];
                if x < 50 {
                    cell.faction_id = 1;
                    cell.color_id = 1;
                    if x == 49 && y == 50 {
                        cell.set_core(true);
                    }
                } else {
                    cell.faction_id = 2;
                    cell.color_id = 2;
                    if x == 52 && y == 50 {
                        cell.set_core(true);
                    }
                }
            }
        }
        AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1)
    }

    #[tokio::test]
    async fn debug_bot_strategy_updates_auto_paint_and_declares_war() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 42,
                war_declare_prob: 1.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );

        let report = run_step(&state).await.expect("bot step should succeed");
        assert_eq!(report.mode, DebugBotMode::Full);
        assert_eq!(report.step, 1);
        assert_eq!(report.strategy.wars_declared, 1);
        assert!(report.strategy.strategy_updates >= 1);

        let war_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars WHERE season_id = ?")
            .bind(season_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(war_count, 1);

        // 勢力1は中核が (4,5) で敵 (5,5) に隣接しているため defend、勢力2は invade または targeted に切り替わる
        let strategies: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT id, auto_paint_mode, auto_paint_strategy FROM users ORDER BY id",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(strategies[0].2, "defend");
        assert!(strategies[1].2 == "invade" || strategies[1].1 == "targeted");
        // 戦術層が中核防衛または前線攻撃を実行し、APが消費されていること
        assert!(report.tactical_actions >= 1);
        assert!(report.tactics.core_defenses >= 1);
    }

    #[tokio::test]
    async fn debug_bot_tactics_respects_max_actions_cap() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 500, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
                .await
                .unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 7,
                max_tactical_actions_per_step: 3,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );
        let report = run_step(&state).await.expect("tactical step should succeed");
        assert!(report.tactical_actions >= 1);
        assert!(report.tactical_actions <= 3);
    }

    #[tokio::test]
    async fn debug_bot_db_failure_leaves_board_painter_ap_version_and_broadcast_unchanged() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 500, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
                .await
                .unwrap();
        }

        // chunks への書き込みを意図的に失敗させるトリガを設置
        sqlx::query(
            "CREATE TRIGGER fail_chunks_write
             BEFORE INSERT ON chunks
             BEGIN
                 SELECT RAISE(ABORT, 'injected chunk write failure');
             END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let before_cells = state.board.read().cells.clone();
        let before_painters = state.board.read().cell_painters.clone();
        let before_dirty = state.board.read().dirty_chunk_ids();
        let before_ver = state.snapshot_version.load(std::sync::atomic::Ordering::Acquire);
        let mut rx = state.broadcast_diff_tx.subscribe();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 7,
                max_tactical_actions_per_step: 5,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );

        let err = run_step(&state).await.expect_err("chunk save failure should return Err");
        assert!(err.contains("戦術ステップ失敗"), "unexpected error: {err}");

        let after_board = state.board.read();
        assert_eq!(after_board.cells, before_cells);
        assert_eq!(after_board.cell_painters, before_painters);
        assert_eq!(after_board.dirty_chunk_ids(), before_dirty);
        drop(after_board);
        assert_eq!(state.snapshot_version.load(std::sync::atomic::Ordering::Acquire), before_ver);
        assert!(rx.try_recv().is_err(), "失敗時に差分配信してはならない");

        let aps: Vec<(i64, i64)> =
            sqlx::query_as("SELECT id, ap FROM users ORDER BY id")
                .fetch_all(&state.pool)
                .await
                .unwrap();
        assert_eq!(aps, vec![(1, 500), (2, 500)]);

        let caps: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a_captures, faction_b_captures FROM diplomacy_wars WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(caps, vec![(0, 0)]);
        assert_eq!(state.debug_bot.lock().step_count, 0, "失敗時に step_count を進めてはならない");
    }

    #[tokio::test]
    async fn debug_bot_step_rejects_frozen_phase_and_stale_generation_or_season_without_mutation() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        let cur_gen = state
            .current_entity_generation_in_executor(&mut *state.pool.acquire().await.unwrap())
            .await
            .unwrap();
        let cur_tick = state.tick_number_at(chrono::Utc::now());

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 9,
                war_declare_prob: 1.0,
                diplomacy_interval_steps: 1,
                ..Default::default()
            },
        );

        // 1. 準備フェーズでは 409 相当 Conflict で拒否し、step_count を進めない
        *state.phase_override.write() = Some(crate::season::SeasonPhase::Preparation);
        let err = run_step_checked(
            &state,
            &DebugBotStepRequest {
                expected_season_id: Some(season_id),
                entity_generation: Some(cur_gen.clone()),
                expected_tick_number: Some(cur_tick),
                ..Default::default()
            },
        )
        .await
        .expect_err("preparation phase must be rejected");
        assert!(matches!(err, DebugBotStepError::Conflict(_)));
        assert_eq!(state.debug_bot.lock().step_count, 0);

        // 2. 凍結フェーズも拒否
        *state.phase_override.write() = Some(crate::season::SeasonPhase::Frozen);
        let err = run_step_checked(
            &state,
            &DebugBotStepRequest {
                expected_season_id: Some(season_id),
                entity_generation: Some(cur_gen.clone()),
                expected_tick_number: Some(cur_tick),
                ..Default::default()
            },
        )
        .await
        .expect_err("frozen phase must be rejected");
        assert!(matches!(err, DebugBotStepError::Conflict(_)));
        assert_eq!(state.debug_bot.lock().step_count, 0);

        // 3. 開催中でも盤面世代 / シーズン / Tick 不一致は拒否
        *state.phase_override.write() = Some(crate::season::SeasonPhase::Active);
        for req in [
            DebugBotStepRequest {
                expected_season_id: Some(season_id + 1),
                entity_generation: Some(cur_gen.clone()),
                expected_tick_number: Some(cur_tick),
                ..Default::default()
            },
            DebugBotStepRequest {
                expected_season_id: Some(season_id),
                entity_generation: Some("stale-gen".to_string()),
                expected_tick_number: Some(cur_tick),
                ..Default::default()
            },
            DebugBotStepRequest {
                expected_season_id: Some(season_id),
                entity_generation: Some(cur_gen),
                expected_tick_number: Some(cur_tick + 99),
                ..Default::default()
            },
        ] {
            let err = run_step_checked(&state, &req)
                .await
                .expect_err("mismatched request must be rejected");
            assert!(matches!(err, DebugBotStepError::Conflict(_)));
            assert_eq!(state.debug_bot.lock().step_count, 0);
        }
    }

    #[test]
    fn debug_bot_tactical_collection_respects_candidate_cap_and_deadline() {
        // 300x300 の大盤面で中央に長い国境（多数の候補）を作る
        let w = 300usize;
        let h = 300usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..h {
            for x in 0..w {
                let cell = &mut board.cells[y * w + x];
                if x < w / 2 {
                    cell.faction_id = 1;
                    cell.color_id = 1;
                    if x == 10 && y % 5 == 0 {
                        cell.set_core(true);
                    }
                } else {
                    cell.faction_id = 2;
                    cell.color_id = 2;
                    if x == w / 2 + 1 && y % 5 == 0 {
                        cell.set_core(true);
                    }
                }
            }
        }
        let summary = BoardSummary::from_board(&board);
        let mut wars = HashSet::new();
        wars.insert((1i64, 2i64));
        let personalities = std::collections::HashMap::new();
        let mut rng = profile::BotRng::new(123);

        let empty_subjects = HashMap::new();
        // 件数上限 16 で打ち切られ、全セル走査 (90,000) より少なく終わること
        let (cands, stats) = tactics::collect_tactical_candidates_with_budget(
            &board,
            &summary,
            &wars,
            &empty_subjects,
            5,
            &personalities,
            &mut rng,
            Instant::now() + std::time::Duration::from_secs(5),
            16,
        );
        assert!(stats.truncated, "候補数上限で打ち切られるべき");
        assert!(cands.len() <= 16);
        assert!(
            stats.visited_cells < w * h,
            "全走査前に打ち切られるべき: visited={}",
            stats.visited_cells
        );

        // 期限切れ (過去時刻) を渡すと 0 セル訪問で即打ち切られること
        let (expired_cands, expired_stats) = tactics::collect_tactical_candidates_with_budget(
            &board,
            &summary,
            &wars,
            &empty_subjects,
            5,
            &personalities,
            &mut rng,
            Instant::now() - std::time::Duration::from_millis(1),
            100,
        );
        assert!(expired_stats.truncated);
        assert_eq!(expired_stats.visited_cells, 0);
        assert!(expired_cands.is_empty());
    }

    #[tokio::test]
    async fn debug_bot_commit_syncs_ap_version_and_diplomacy_events() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 500, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        let mut ev_rx = state.broadcast_tx.subscribe();
        let before_ap_ver_1 = state.user_ap_sync_versions.get(&1).map(|v| *v).unwrap_or(0);
        let before_ap_ver_2 = state.user_ap_sync_versions.get(&2).map(|v| *v).unwrap_or(0);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 42,
                war_declare_prob: 1.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 4,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );

        let report = run_step(&state).await.expect("bot step should succeed");
        assert_eq!(report.strategy.wars_declared, 1);
        assert!(report.tactical_actions >= 1);

        let after_ap_ver_1 = state.user_ap_sync_versions.get(&1).map(|v| *v).unwrap_or(0);
        let after_ap_ver_2 = state.user_ap_sync_versions.get(&2).map(|v| *v).unwrap_or(0);
        assert!(
            after_ap_ver_1 > before_ap_ver_1 || after_ap_ver_2 > before_ap_ver_2,
            "消費したユーザーの AP 版が更新されるべき"
        );

        let mut saw_campaign_changed = false;
        while let Ok(frame) = ev_rx.try_recv() {
            if String::from_utf8_lossy(&frame).contains("campaign_changed") {
                saw_campaign_changed = true;
            }
        }
        assert!(saw_campaign_changed, "外交変更後に campaign_changed が配信されるべき");
    }

    async fn setup_multi_faction_state() -> AppState {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100 陸地盤面に 4 勢力を配置:
        //   勢力1: 左上 (x<50, y<50)
        //   勢力2: 左下 (x<50, y>=50)  ※勢力1と隣接
        //   勢力3: 右上 (x>=50, y<50)  ※勢力1と隣接
        //   勢力4: 右下 (x>=50, y>=50) ※勢力2・3と隣接
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for y in 0..100 {
            for x in 0..100 {
                let fid: u16 = match (x < 50, y < 50) {
                    (true, true) => 1,
                    (true, false) => 2,
                    (false, true) => 3,
                    (false, false) => 4,
                };
                let cell = &mut board.cells[y * 100 + x];
                cell.faction_id = fid;
                cell.color_id = fid as u8;
            }
        }
        board.cells[25 * 100 + 25].set_core(true);
        board.cells[75 * 100 + 25].set_core(true);
        board.cells[25 * 100 + 75].set_core(true);
        board.cells[75 * 100 + 75].set_core(true);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2, "帝国B"), (3, "覇権C"), (4, "共和国D")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        state
    }

    #[tokio::test]
    async fn debug_bot_dynamic_alliance_form_and_join_respects_situation_and_rules() {
        let state = setup_multi_faction_state().await;
        let season_id = state.current_season_id();

        // 1 と 2 が共通の敵 3 と交戦中、4 は再加盟クールダウン中
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
                .await
                .unwrap();
            crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO alliance_cooldowns(season_id, faction_id, remaining_ticks) VALUES (?, 4, 10)",
        )
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 101,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 1.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );

        let report = run_step(&state).await.expect("alliance form step should succeed");
        assert_eq!(report.strategy.alliances_formed, 1);
        assert_eq!(report.strategy.alliances_joined, 0);
        assert_eq!(report.strategy.alliances_left, 0);

        // クールダウン中の 4 は除外され、共通の敵 3 を持つ 1 と 2 が結成する
        let members: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE season_id = ? ORDER BY faction_id",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(members, vec![1, 2]);

        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert!(kinds.contains(&"alliance_formed".to_string()));
        assert!(kinds.contains(&"alliance_joined".to_string()));

        // クールダウン解除後、4 も 3 と交戦中なら既存同盟へ途中参加する（敵の 3 は参加不可）
        sqlx::query("DELETE FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 4")
            .bind(season_id)
            .execute(&state.pool)
            .await
            .unwrap();
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 4, 3, "2026")
                .await
                .unwrap();
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 202,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 1.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );

        let report2 = run_step(&state).await.expect("alliance join step should succeed");
        assert_eq!(report2.strategy.alliances_joined, 1);

        let members2: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE season_id = ? ORDER BY faction_id",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(members2, vec![1, 2, 4]);
    }

    #[tokio::test]
    async fn debug_bot_dynamic_alliance_leave_applies_cooldown_and_dissolves_empty() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }

        // 1 と 2 が同盟中かつ互いにしか隣接していない（拡張詰まり）
        let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '旧同盟', 120)")
            .bind(season_id)
            .execute(&state.pool)
            .await
            .unwrap()
            .last_insert_rowid();
        sqlx::query(
            "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
             VALUES (?, ?, 1, 1), (?, ?, 2, 0)",
        )
        .bind(season_id)
        .bind(aid)
        .bind(season_id)
        .bind(aid)
        .execute(&state.pool)
        .await
        .unwrap();

        let mut ev_rx = state.broadcast_tx.subscribe();
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 303,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 1.0,
                alliance_join_prob: 1.0,
                alliance_leave_prob: 1.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        // 1 ステップ目: 拡張詰まりの Aggressive (1) が離反し、同ステップでの即再加盟は起きない
        let rep1 = run_step(&state).await.expect("leave step 1 should succeed");
        assert_eq!(rep1.strategy.alliances_left, 1);
        assert_eq!(rep1.strategy.alliances_joined, 0);
        assert_eq!(rep1.strategy.alliances_formed, 0);

        let remaining: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY faction_id",
        )
        .bind(aid)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(remaining, vec![2]);

        let expected_cd = i64::from(state.current_game_rules().alliance_rejoin_cooldown_ticks);
        if expected_cd > 0 {
            let cd: Option<i64> = sqlx::query_scalar(
                "SELECT remaining_ticks FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 1",
            )
            .bind(season_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap();
            assert_eq!(cd, Some(expected_cd));
        }

        let mut saw_alliance_changed = false;
        while let Ok(frame) = ev_rx.try_recv() {
            if String::from_utf8_lossy(&frame).contains("alliance_changed") {
                saw_alliance_changed = true;
            }
        }
        assert!(saw_alliance_changed, "離反後に alliance_changed が配信されるべき");

        // 2 ステップ目: 単独残存となった 2 も脱退し、空になった同盟が解散される
        let rep2 = run_step(&state).await.expect("leave step 2 should succeed");
        assert_eq!(rep2.strategy.alliances_left, 1);
        let alliance_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alliances WHERE season_id = ?")
            .bind(season_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(alliance_count, 0);

        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert!(kinds.contains(&"alliance_left".to_string()));
        assert!(kinds.contains(&"alliance_dissolved".to_string()));
    }

    #[tokio::test]
    async fn debug_bot_dynamic_war_restrains_overstretched_and_ceasefire_prefers_strained() {
        // 1. 圧倒的優勢な Aggressive vs Aggressive の戦争は停戦せず、
        //    多正面戦・Defensive の戦争は停戦スケジュールされること
        let state = setup_multi_faction_state().await;
        let season_id = state.current_season_id();

        // 勢力1に領土の大半を与えて圧倒的優勢にする（1=7500, 2=500, 3=1000, 4=1000）
        {
            let mut board = state.board.write();
            for y in 0..100 {
                for x in 0..100 {
                    let fid: u16 = if y < 75 {
                        1
                    } else if x < 20 {
                        2
                    } else if x < 60 {
                        3
                    } else {
                        4
                    };
                    let cell = &mut board.cells[y * 100 + x];
                    cell.faction_id = fid;
                    cell.color_id = fid as u8;
                    cell.set_core(false);
                }
            }
            board.cells[10 * 100 + 10].set_core(true);
            board.cells[90 * 100 + 10].set_core(true);
            board.cells[90 * 100 + 40].set_core(true);
            board.cells[90 * 100 + 80].set_core(true);
        }

        // 1(圧倒的優勢・Aggressive) vs 2(Aggressive) のみ交戦中 → 停戦スコアが負なので停戦されない
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
                .await
                .unwrap();
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 404,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Aggressive);
            rt.personalities.insert(3, profile::BotPersonality::Defensive);
            rt.personalities.insert(4, profile::BotPersonality::Defensive);
        }
        let rep_no_cf = run_step(&state).await.expect("step without ceasefire should succeed");
        assert_eq!(rep_no_cf.strategy.ceasefires_scheduled, 0);

        // 3(Defensive) vs 4(Defensive) を追加すると、こちらが優先的に停戦スケジュールされる
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 3, 4, "2026")
                .await
                .unwrap();
        }
        let rep_cf = run_step(&state).await.expect("step with ceasefire should succeed");
        assert_eq!(rep_cf.strategy.ceasefires_scheduled, 1);

        let scheduled: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT sender, recipient FROM ceasefire_schedules WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(scheduled, vec![(3, 4)]);

        // 2. 隣接する未交戦ペアでも、双方が中核危機・多正面戦下なら宣戦を自制すること
        //    (3 と 4 は 1・2 と交戦中で中核脅威下、1 と 4 の隣接ペアのみ未交戦)
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
                .await
                .unwrap();
            crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
                .await
                .unwrap();
            crate::db::wars::declare(&mut db, season_id, 2, 4, "2026")
                .await
                .unwrap();
        }
        // 勢力1の中核 (10,10) の隣を敵3に、勢力4の中核 (80,90) の隣を敵2にして双方を中核危機にする
        {
            let mut board = state.board.write();
            board.cells[10 * 100 + 11].faction_id = 3;
            board.cells[10 * 100 + 11].color_id = 3;
            board.cells[90 * 100 + 81].faction_id = 2;
            board.cells[90 * 100 + 81].color_id = 2;
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 505,
                war_declare_prob: 1.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Defensive);
            rt.personalities.insert(4, profile::BotPersonality::Defensive);
        }
        // 1 と 4 は盤面上で隣接かつ未交戦だが、双方が多正面戦＋中核危機のため宣戦を自制する
        let rep_restrain = run_step(&state).await.expect("restrain step should succeed");
        assert_eq!(rep_restrain.strategy.wars_declared, 0);
    }

    async fn setup_n_faction_state(n: i64) -> AppState {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        let band = (100 / n.max(1)) as usize;
        for i in 0..n {
            let fid = (i + 1) as u16;
            let x0 = (i as usize) * band;
            let x1 = if i + 1 == n { 100 } else { x0 + band };
            for y in 0..100 {
                for x in x0..x1 {
                    let cell = &mut board.cells[y * 100 + x];
                    cell.faction_id = fid;
                    cell.color_id = (fid % 250) as u8;
                }
            }
            board.cells[50 * 100 + (x0 + (x1 - x0) / 2)].set_core(true);
        }

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for fid in 1..=n {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(format!("勢力{fid}"))
            .bind(fid % 250)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{fid}"))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        state
    }

    #[tokio::test]
    async fn debug_bot_ally_join_reloads_actual_wars_excluding_truce_wait() {
        // 勢力1(宣戦国A) + 勢力2(途中参戦X) の同盟、勢力3(防衛B) + 勢力4(防衛C) の同盟
        // X(2) と C(4) は不可侵中。勢力5(中立D) は C(4) と交戦中。
        let state = setup_n_faction_state(5).await;
        let season_id = state.current_season_id();

        let aid_att = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '攻同盟', 10)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        let aid_def = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '防同盟', 20)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        for (aid, fid, des) in [(aid_att, 1i64, 1i64), (aid_att, 2, 0), (aid_def, 3, 1), (aid_def, 4, 0)] {
            sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, ?)")
                .bind(season_id).bind(aid).bind(fid).bind(des).execute(&state.pool).await.unwrap();
        }

        // X(2) - C(4) の不可侵を設定
        sqlx::query("INSERT INTO diplomacy_truces(season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (?, 2, 4, 20, '2026')")
            .bind(season_id).execute(&state.pool).await.unwrap();
        // A(1) が B(3) に宣戦布告 -> B(3)・C(4) が防衛側、X(2) は未参戦
        let (war_id_1, war_id_2) = {
            let mut db = state.pool.acquire().await.unwrap();
            let w1 = crate::db::wars::declare(&mut db, season_id, 1, 3, "2026").await.unwrap();
            // D(5) と C(4) の交戦を作成
            let w2 = crate::db::wars::declare(&mut db, season_id, 5, 4, "2026").await.unwrap();
            (w1, w2)
        };

        // A(1)-B(3), A(1)-C(4), B(3)-D(5), D(5)-C(4) および war_id_2 をあらかじめ停戦予約済みにしておけば、
        // 停戦候補は X(2) の新規交戦先（war_id_1 の同盟戦）だけになる
        for (fa, fb) in [(1i64, 3i64), (1, 4), (3, 5), (4, 5)] {
            sqlx::query("INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick) VALUES (?, 0, ?, ?, 999)")
                .bind(season_id).bind(fa).bind(fb).execute(&state.pool).await.unwrap();
        }
        sqlx::query("INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick) VALUES (?, ?, 5, 3, 999)")
            .bind(season_id).bind(war_id_2).execute(&state.pool).await.unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 707,
                war_declare_prob: 0.0,
                ally_join_prob: 1.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
            rt.personalities.insert(3, profile::BotPersonality::Defensive);
            rt.personalities.insert(4, profile::BotPersonality::Defensive);
        }

        let rep = run_step(&state).await.expect("ally join + ceasefire step should succeed");
        assert_eq!(rep.strategy.ally_joins, 1);

        // X(2)-B(3) は即交戦、X(2)-C(4) は不可侵待ち（diplomacy_wars にない）
        let x_wars: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ? AND (faction_a = 2 OR faction_b = 2)",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(x_wars, vec![(2, 3)]);

        // X(2)-C(4) には個別停戦も一括停戦も予約されず、X(2)-B(3) を含む war_id_1 の一括停戦のみ予約される
        let xc_sched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND sender IN (2, 4) AND recipient IN (2, 4)",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(xc_sched, 0, "不可侵待ちの X-C に停戦予約してはならない");
        let x_indiv_sched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND war_id = 0 AND (sender = 2 OR recipient = 2)",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(x_indiv_sched, 0, "同盟戦の交戦ペアに個別停戦を予約してはならない");
        let w1_sched: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ? AND war_id = ?",
        )
        .bind(season_id)
        .bind(war_id_1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(w1_sched, 1);
        assert_eq!(rep.strategy.campaign_ceasefires_scheduled, 1);
    }

    #[tokio::test]
    async fn debug_bot_ally_join_filters_ineligible_before_top_candidates() {
        // 勢力1(宣戦国), 勢力2..=6(脱退済み・資格なし高得点5勢力), 勢力7(資格あり6番目), 勢力8(防衛側)
        let state = setup_n_faction_state(8).await;
        let season_id = state.current_season_id();

        let aid_att = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '攻同盟', 10)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1)")
            .bind(season_id).bind(aid_att).execute(&state.pool).await.unwrap();
        for fid in 2..=7i64 {
            sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, 0)")
                .bind(season_id).bind(aid_att).bind(fid).execute(&state.pool).await.unwrap();
        }
        let war_id = {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 8, "2026").await.unwrap()
        };
        // 2..=6 を同盟から脱退させて参戦資格を失わせる（war_members 行は joined=0 のまま残る）
        for fid in 2..=6i64 {
            sqlx::query("DELETE FROM alliance_members WHERE alliance_id = ? AND faction_id = ?")
                .bind(aid_att).bind(fid).execute(&state.pool).await.unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 808,
                war_declare_prob: 0.0,
                ally_join_prob: 1.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            for fid in 2..=6i64 {
                rt.personalities.insert(fid, profile::BotPersonality::Aggressive);
            }
            rt.personalities.insert(7, profile::BotPersonality::Defensive);
        }

        let rep = run_step(&state).await.expect("eligible 6th faction should join");
        assert_eq!(rep.strategy.ally_joins, 1);

        let joined_fids: Vec<i64> = sqlx::query_scalar(
            "SELECT fid FROM war_members WHERE war_id = ? AND attacking = 1 AND joined = 1 ORDER BY fid",
        )
        .bind(war_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(joined_fids, vec![1, 7]);
    }

    #[tokio::test]
    async fn debug_bot_ceasefire_skips_already_scheduled_before_top_cap() {
        // 4 組の戦争を用意し、上位 3 組を予約済みにしても 4 組目が選ばれること
        let state = setup_n_faction_state(8).await;
        let season_id = state.current_season_id();
        {
            let mut db = state.pool.acquire().await.unwrap();
            for (a, b) in [(1i64, 2i64), (3, 4), (5, 6), (7, 8)] {
                crate::db::wars::declare(&mut db, season_id, a, b, "2026").await.unwrap();
            }
        }
        for (a, b) in [(1i64, 2i64), (3, 4), (5, 6)] {
            sqlx::query("INSERT INTO ceasefire_schedules(season_id, war_id, sender, recipient, effective_tick) VALUES (?, 0, ?, ?, 555)")
                .bind(season_id).bind(a).bind(b).execute(&state.pool).await.unwrap();
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 909,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            for fid in 1..=8i64 {
                rt.personalities.insert(fid, profile::BotPersonality::Defensive);
            }
        }

        let rep = run_step(&state).await.expect("4th unscheduled pair should be picked");
        assert_eq!(rep.strategy.ceasefires_scheduled, 1);

        let rows: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT sender, recipient, effective_tick FROM ceasefire_schedules WHERE season_id = ? ORDER BY sender, recipient",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], (1, 2, 555));
        assert_eq!(rows[1], (3, 4, 555));
        assert_eq!(rows[2], (5, 6, 555));
        assert_eq!((rows[3].0, rows[3].1), (7, 8));
    }

    #[tokio::test]
    async fn debug_bot_alliance_leave_considers_unclaimed_adjacent_land() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        // 勢力1 と勢力2 の外周に未占領陸地を作る（隣接空地あり）
        {
            let mut board = state.board.write();
            for y in 0..100 {
                board.cells[y * 100].faction_id = 0;
                board.cells[y * 100].color_id = 0;
                board.cells[y * 100 + 99].faction_id = 0;
                board.cells[y * 100 + 99].color_id = 0;
            }
        }
        let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '同盟X', 120)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1), (?, ?, 2, 0)")
            .bind(season_id).bind(aid).bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 111,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 1.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        // 隣接空地があるので「拡張詰まり」にならず離反しない
        let rep_open = run_step(&state).await.expect("open land step should succeed");
        assert_eq!(rep_open.strategy.alliances_left, 0);

        // 同じ条件で隣接空地だけ埋める（拡張詰まり）と離反する
        {
            let mut board = state.board.write();
            for y in 0..100 {
                board.cells[y * 100].faction_id = 1;
                board.cells[y * 100].color_id = 1;
                board.cells[y * 100 + 99].faction_id = 2;
                board.cells[y * 100 + 99].color_id = 2;
            }
        }
        let rep_closed = run_step(&state).await.expect("closed land step should succeed");
        assert_eq!(rep_closed.strategy.alliances_left, 1);
    }

    #[tokio::test]
    async fn debug_bot_alliance_founder_is_seeded_and_not_fixed_to_smaller_id() {
        let mut founders = std::collections::HashSet::new();
        for seed in 1u64..40 {
            let state = setup_n_faction_state(2).await;
            let season_id = state.current_season_id();
            update_config(
                &state,
                DebugBotConfig {
                    mode: DebugBotMode::Full,
                    seed,
                    war_declare_prob: 0.0,
                    ally_join_prob: 0.0,
                    ceasefire_prob: 0.0,
                    alliance_prob: 1.0,
                    alliance_join_prob: 0.0,
                    alliance_leave_prob: 0.0,
                    diplomacy_interval_steps: 1,
                    max_tactical_actions_per_step: 0,
                    ..Default::default()
                },
            );
            let rep = run_step(&state).await.unwrap();
            assert_eq!(rep.strategy.alliances_formed, 1);
            let founder: i64 = sqlx::query_scalar(
                "SELECT faction_id FROM alliance_members WHERE season_id = ? AND designated = 1",
            )
            .bind(season_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
            founders.insert(founder);
            if founders.len() == 2 {
                // 同一シードでの再現性も確認
                let replay = setup_n_faction_state(2).await;
                let replay_sid = replay.current_season_id();
                update_config(
                    &replay,
                    DebugBotConfig {
                        mode: DebugBotMode::Full,
                        seed,
                        war_declare_prob: 0.0,
                        ally_join_prob: 0.0,
                        ceasefire_prob: 0.0,
                        alliance_prob: 1.0,
                        alliance_join_prob: 0.0,
                        alliance_leave_prob: 0.0,
                        diplomacy_interval_steps: 1,
                        max_tactical_actions_per_step: 0,
                        ..Default::default()
                    },
                );
                run_step(&replay).await.unwrap();
                let replay_founder: i64 = sqlx::query_scalar(
                    "SELECT faction_id FROM alliance_members WHERE season_id = ? AND designated = 1",
                )
                .bind(replay_sid)
                .fetch_one(&replay.pool)
                .await
                .unwrap();
                assert_eq!(replay_founder, founder);
                break;
            }
        }
        assert!(founders.contains(&1) && founders.contains(&2), "両勢力が盟主になり得るべき: {founders:?}");
    }

    #[tokio::test]
    async fn debug_bot_alliance_history_failure_rolls_back_state_cooldown_and_broadcast() {
        let state = setup_n_faction_state(2).await;
        let season_id = state.current_season_id();
        let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '旧同盟', 120)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 1, 1), (?, ?, 2, 0)")
            .bind(season_id).bind(aid).bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

        sqlx::query(
            "CREATE TRIGGER fail_timelapse_events
             BEFORE INSERT ON timelapse_events
             BEGIN
                 SELECT RAISE(ABORT, 'injected timelapse failure');
             END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let mut ev_rx = state.broadcast_tx.subscribe();
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 333,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 1.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        let err = run_step(&state).await.expect_err("history insert failure should fail tx");
        assert!(err.contains("外交ステップ失敗"), "unexpected error: {err}");

        let members: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE alliance_id = ? ORDER BY faction_id",
        )
        .bind(aid)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(members, vec![1, 2], "所属がロールバックされるべき");

        let cd_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(cd_count, 0, "クールダウンがロールバックされるべき");
        assert_eq!(state.debug_bot.lock().step_count, 0, "step_count が進まないべき");
        assert!(ev_rx.try_recv().is_err(), "失敗時に配信してはならない");
    }

    #[tokio::test]
    async fn debug_bot_dynamic_protectorate_form_and_revolt() {
        let state = setup_n_faction_state(3).await;
        let season_id = state.current_season_id();
        // 勢力1(大国: 8000マス) と 勢力2(小国: 1000マス) と 勢力3(同盟所属: 1000マス)
        {
            let mut board = state.board.write();
            for y in 0..100 {
                for x in 0..100 {
                    let fid: u16 = if x < 80 {
                        1
                    } else if x < 90 {
                        2
                    } else {
                        3
                    };
                    let cell = &mut board.cells[y * 100 + x];
                    cell.faction_id = fid;
                    cell.color_id = fid as u8;
                    cell.set_core(false);
                }
            }
            board.cells[50 * 100 + 40].set_core(true);
            board.cells[50 * 100 + 85].set_core(true);
            board.cells[50 * 100 + 95].set_core(true);
        }
        // 勢力3を同盟に所属させて保護国候補から除外されることも確認
        let aid = sqlx::query("INSERT INTO alliances(season_id, name, color_id) VALUES (?, '既存同盟', 50)")
            .bind(season_id).execute(&state.pool).await.unwrap().last_insert_rowid();
        sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, 3, 1)")
            .bind(season_id).bind(aid).execute(&state.pool).await.unwrap();

        let mut ev_rx = state.broadcast_tx.subscribe();
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 606,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                protectorate_prob: 1.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Expansionist);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        // 1. 大国1が非同盟の弱小2を保護国化
        let rep = run_step(&state).await.expect("protectorate form should succeed");
        assert_eq!(rep.strategy.protectorates_formed, 1);

        let rels: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(rels, vec![(1, 2)]);

        let mut saw_prot_changed = false;
        while let Ok(frame) = ev_rx.try_recv() {
            if String::from_utf8_lossy(&frame).contains("protectorate_changed") {
                saw_prot_changed = true;
            }
        }
        assert!(saw_prot_changed, "保護国成立後に protectorate_changed が配信されるべき");

        // 2. 保護国2が宗主国1と同等以上に成長し Aggressive なら独立戦争を起こす
        {
            let mut board = state.board.write();
            for y in 0..100 {
                for x in 45..90 {
                    let cell = &mut board.cells[y * 100 + x];
                    cell.faction_id = 2;
                    cell.color_id = 2;
                }
            }
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 607,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 1.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Aggressive);
        }

        let rep2 = run_step(&state).await.expect("protectorate revolt should succeed");
        assert_eq!(rep2.strategy.protectorate_revolts, 1);

        let rels_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM protectorates WHERE season_id = ?")
            .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(rels_after, 0);

        let wars_after: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(wars_after, vec![(1, 2)]);

        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM timelapse_events WHERE season_id = ? ORDER BY id",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert!(kinds.contains(&"protectorate_formed".to_string()));
        assert!(kinds.contains(&"protectorate_ended".to_string()));
    }

    #[tokio::test]
    async fn debug_bot_report_includes_non_core_cession_border_hints() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "王国A"), (2i64, "帝国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid).bind(format!("u{fid}")).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 711,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        let rep = run_step(&state).await.expect("step should succeed");
        let hint_1_to_2 = rep
            .cession_hints
            .iter()
            .find(|h| h.from_fid == 1 && h.to_fid == 2)
            .expect("1 -> 2 の隣接割譲ヒントが返るべき");
        assert!(!hint_1_to_2.spans.is_empty());
        // (49, 50) は勢力1の中核なのでヒントに含まれないこと
        for &[y, x1, x2] in &hint_1_to_2.spans {
            assert!(!(y == 50 && x1 <= 49 && 49 <= x2), "中核セルを含んではならない");
        }
    }

    #[tokio::test]
    async fn debug_bot_tactics_protectorate_defense_port_capture_and_reinforce() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100 盤面: y=0 を海にし、未占領陸地も配置する
        let w = 100usize;
        let h = 100usize;
        let mut terrain = vec![1u8; w * h];
        for x in 0..w {
            terrain[x] = 0; // 北端は海
        }
        let mut board = Board::from_terrain(w, h, &terrain);
        // 勢力1 (宗主国): x=1..8, y=1..12, 中核は (2, 10)（脅威なし）
        for y in 1..12 {
            for x in 1..8 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 1;
                c.color_id = 1;
                c.layers = 1;
            }
        }
        board.cells[10 * w + 2].set_core(true);
        // 勢力2 (保護国): x=1..8, y=12..18, 中核 (7, 12)
        for y in 12..18 {
            for x in 1..8 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 2;
                c.color_id = 2;
                c.layers = 1;
            }
        }
        board.cells[12 * w + 7].set_core(true);
        // 勢力3 (敵): x=8..18, y=1..18, 中核 (16, 10)（遠く離す）＋突出セル (7, 11)
        for y in 1..18 {
            for x in 8..18 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 3;
                c.color_id = 3;
                c.layers = 1;
            }
        }
        board.cells[10 * w + 16].set_core(true);
        {
            // (7, 11) は宗主国1 ((6, 11), (7, 10)) と保護国2の中核 (7, 12) の双方に 4 近傍で接する
            let c = &mut board.cells[11 * w + 7];
            c.faction_id = 3;
            c.color_id = 3;
            c.layers = 1;
        }
        // 勢力4 (小国の別敵、勢力1とは隣接のみだが保護国中核を脅かさない)
        for y in 1..4 {
            for x in 0..1 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 4;
                c.color_id = 4;
                c.layers = 1;
            }
        }
        board.cells[2 * w].set_core(true);
        // (25, 10) 以降は未占領陸地で、一部に旧中核履歴ありのマスを混ぜる
        board.cells[10 * w + 25].old_core_faction = 9;
        board.cells[10 * w + 25].set_old_core_ttl(10);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "宗主A"), (2i64, "保護B"), (3i64, "敵C"), (4i64, "小敵D")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', ?, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{fid}"))
            .bind(if fid == 2 { 0i64 } else { 500i64 })
            .bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (?, 1, 2, '2026')",
        )
        .bind(season_id).execute(&state.pool).await.unwrap();
        let mut db = state.pool.acquire().await.unwrap();
        for (a, b) in [(1i64, 3i64), (1, 4), (2, 3)] {
            crate::db::wars::declare(&mut db, season_id, a, b, "2026")
                .await
                .unwrap();
        }
        drop(db);

        // 戦略・戦術候補に保護国援護・沿岸奪取・前線補強・未占領ヒントが含まれること
        {
            let board_guard = state.board.read();
            let summary = BoardSummary::from_board(&board_guard);
            let hints = summary.build_unclaimed_land_hints();
            assert!(!hints.is_empty(), "未占領陸地ヒントが返るべき");
            assert!(!hints.contains(&[25, 10]), "旧中核履歴ありの未占領マスは除外するべき");

            let mut wars = HashSet::new();
            wars.insert((1i64, 3i64));
            wars.insert((1i64, 4i64));
            wars.insert((2i64, 3i64));
            let mut subjects = HashMap::new();
            subjects.insert(1u16, vec![2u16]);
            let mut rng = profile::BotRng::new(11);
            let (cands, _) = tactics::collect_tactical_candidates_with_budget(
                &board_guard,
                &summary,
                &wars,
                &subjects,
                5,
                &HashMap::new(),
                &mut rng,
                Instant::now() + std::time::Duration::from_secs(5),
                500,
            );
            assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::ProtectorateDefense) && c.fid == 1 && c.x == 7 && c.y == 11));
            assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::PortCapture) && c.fid == 1 && c.y == 1 && c.x == 8));
            assert!(cands.iter().any(|c| matches!(c.reason, tactics::TacticalReason::FrontlineReinforce) && c.fid == 1 && c.y == 1 && c.x == 7));
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 713,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 40,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Defensive);
            rt.personalities.insert(3, profile::BotPersonality::Aggressive);
            rt.personalities.insert(4, profile::BotPersonality::Expansionist);
        }
        let rep = run_step(&state).await.expect("step should succeed");
        assert!(!rep.unclaimed_land_hints.is_empty());
        assert!(rep.tactics.protectorate_defenses >= 1);
        assert!(rep.tactics.port_captures >= 1);
        assert!(rep.tactics.frontline_reinforces >= 1);
        // 宗主国1は小国の敵4よりも、保護国2の中核を脅かす敵3を優先標的とする
        let target_fid: i64 = sqlx::query_scalar(
            "SELECT auto_paint_strategy_faction_id FROM users WHERE id = 1",
        )
        .fetch_one(&state.pool).await.unwrap();
        assert_eq!(target_fid, 3);
    }

    #[tokio::test]
    async fn debug_bot_alliance_transfer_and_kick_respects_situation_and_rules() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100 盤面:
        // 勢力1 (弱小盟主: 100マス), 勢力2 (最大メンバー: 1000マス), 勢力3 (孤立小国: 100マス)
        let w = 100usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..10 {
            for x in 0..10 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 1;
                c.color_id = 1;
            }
        }
        board.cells[0].set_core(true);
        for y in 0..50 {
            for x in 10..30 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 2;
                c.color_id = 2;
            }
        }
        board.cells[25 * w + 20].set_core(true);
        for y in 80..90 {
            for x in 80..90 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 3;
                c.color_id = 3;
            }
        }
        board.cells[85 * w + 85].set_core(true);
        // 勢力4 (同盟外の敵。war_offers の掃除確認用)
        for y in 0..10 {
            for x in 30..40 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 4;
                c.color_id = 4;
            }
        }
        board.cells[5 * w + 35].set_core(true);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "盟主A"), (2i64, "強国B"), (3i64, "孤立C"), (4i64, "敵D")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '北方同盟', 100)",
        )
        .bind(season_id).execute(&state.pool).await.unwrap();
        for (fid, des) in [(1i64, 1i64), (2, 0), (3, 0)] {
            sqlx::query(
                "INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated)
                 VALUES (?, 1, ?, ?)",
            )
            .bind(season_id).bind(fid).bind(des)
            .execute(&state.pool).await.unwrap();
        }
        // 戦争を作成し、旧盟主1の war_offer を仕込む
        let mut db = state.pool.acquire().await.unwrap();
        let war_id = crate::db::wars::declare(&mut db, season_id, 2, 4, "2026")
            .await
            .unwrap();
        drop(db);
        sqlx::query(
            "INSERT INTO war_offers(war_id, sender, recipient, expires_tick, effective_tick)
             VALUES (?, 1, 4, 100, 120)",
        )
        .bind(war_id).execute(&state.pool).await.unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 801,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 1.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Expansionist);
            rt.personalities.insert(2, profile::BotPersonality::Aggressive);
            rt.personalities.insert(3, profile::BotPersonality::Expansionist);
        }

        // 1回目: 盟主1 (100) < 強国2 (1000) の 40% → 盟主委譲が発生し、war_offers が掃除される
        let rep1 = run_step(&state).await.expect("transfer step should succeed");
        assert_eq!(rep1.strategy.alliances_transferred, 1);
        assert_eq!(rep1.strategy.alliances_kicked, 0);
        let new_leader: i64 = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE alliance_id = 1 ORDER BY designated DESC, id ASC LIMIT 1",
        )
        .fetch_one(&state.pool).await.unwrap();
        assert_eq!(new_leader, 2);
        let offer_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_offers WHERE war_id = ?")
            .bind(war_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(offer_cnt, 0);

        // 2回目: 委譲はもう不要、新盟主2 (Aggressive) が孤立した勢力3を除名し、クールダウンは付与しない
        let rep2 = run_step(&state).await.expect("kick step should succeed");
        assert_eq!(rep2.strategy.alliances_transferred, 0);
        assert_eq!(rep2.strategy.alliances_kicked, 1);
        let rem_members: Vec<i64> = sqlx::query_scalar(
            "SELECT faction_id FROM alliance_members WHERE alliance_id = 1 ORDER BY faction_id",
        )
        .fetch_all(&state.pool).await.unwrap();
        assert_eq!(rem_members, vec![1, 2]);
        let cd_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 3",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(cd_cnt, 0, "除名された勢力には再加盟クールダウンを付与してはならない");
        let payload_json: String = sqlx::query_scalar(
            "SELECT payload_json FROM timelapse_events WHERE season_id = ? AND kind = 'alliance_left' AND faction_a = 3",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert!(payload_json.contains("\"reason\":\"kick\""), "payload={payload_json}");
    }

    #[tokio::test]
    async fn debug_bot_ceasefire_proposal_can_be_rejected_by_dominant_aggressor() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100: 勢力1 (8000マス・Aggressive), 勢力2 (2000マス・Defensive)
        let w = 100usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..h {
            for x in 0..w {
                let fid: u16 = if y < 80 { 1 } else { 2 };
                let c = &mut board.cells[y * w + x];
                c.faction_id = fid;
                c.color_id = fid as u8;
            }
        }
        board.cells[10 * w + 10].set_core(true);
        board.cells[90 * w + 10].set_core(true);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "覇権A"), (2i64, "小国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        let mut db = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db, season_id, 1, 2, "2026").await.unwrap();
        drop(db);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 811,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        let rep = run_step(&state).await.expect("reject step should succeed");
        assert_eq!(rep.strategy.ceasefires_proposed, 1);
        assert_eq!(rep.strategy.ceasefires_rejected, 1);
        assert_eq!(rep.strategy.ceasefires_scheduled, 0);

        let prop_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?")
            .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(prop_cnt, 0);
        let sched_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ?")
            .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(sched_cnt, 0);
    }

    #[tokio::test]
    async fn debug_bot_campaign_joint_ceasefire_schedules_for_strained_alliance_war() {
        let state = setup_n_faction_state(4).await;
        let season_id = state.current_season_id();
        sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '東同盟', 100), (2, ?, '西同盟', 101)")
            .bind(season_id).bind(season_id).execute(&state.pool).await.unwrap();
        for (aid, fid, des) in [(1i64, 1i64, 1i64), (1, 2, 0), (2, 3, 1), (2, 4, 0)] {
            sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, ?, ?, ?)")
                .bind(season_id).bind(aid).bind(fid).bind(des).execute(&state.pool).await.unwrap();
        }
        let mut db = state.pool.acquire().await.unwrap();
        let war_id = crate::db::wars::declare(&mut db, season_id, 1, 3, "2026").await.unwrap();
        drop(db);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 812,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            for fid in 1..=4i64 {
                rt.personalities.insert(fid, profile::BotPersonality::Defensive);
            }
        }

        let rep = run_step(&state).await.expect("joint ceasefire step should succeed");
        assert_eq!(rep.strategy.ceasefires_proposed, 1);
        assert_eq!(rep.strategy.campaign_ceasefires_scheduled, 1);
        assert_eq!(rep.strategy.ceasefires_scheduled, 0);

        let sched_wars: Vec<i64> = sqlx::query_scalar(
            "SELECT war_id FROM ceasefire_schedules WHERE season_id = ?",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(sched_wars, vec![war_id]);
    }

    #[tokio::test]
    async fn debug_bot_war_grudge_triggers_war_declare_respecting_rules() {
        // 勢力1-2(同盟), 勢力2-3(不可侵), 勢力3-4(自由隣接)
        let state = setup_n_faction_state(4).await;
        let season_id = state.current_season_id();
        sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '同盟A', 100)")
            .bind(season_id).execute(&state.pool).await.unwrap();
        for fid in [1i64, 2i64] {
            sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, 1, ?, ?)")
                .bind(season_id).bind(fid).bind(if fid == 1 { 1i64 } else { 0i64 })
                .execute(&state.pool).await.unwrap();
        }
        sqlx::query("INSERT INTO diplomacy_truces(season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (?, 2, 3, 20, '2026')")
            .bind(season_id).execute(&state.pool).await.unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 912,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        // 1. 同盟(1-2)・不可侵(2-3) の因縁だけでは宣戦しない
        let blocked_req = DebugBotStepRequest {
            war_grudges: vec![(1, 2), (2, 3)],
            ..Default::default()
        };
        let rep_blocked = run_step_checked(&state, &blocked_req)
            .await
            .expect("blocked grudge step should succeed");
        assert_eq!(rep_blocked.strategy.wars_declared, 0);

        // 2. 自由隣接(3-4)の因縁は war_declare_prob=0.0 でも高確率 (0.75) で宣戦する
        let mut declared = false;
        let grudge_req = DebugBotStepRequest {
            war_grudges: vec![(1, 2), (2, 3), (3, 4)],
            ..Default::default()
        };
        for _ in 0..8 {
            let rep = run_step_checked(&state, &grudge_req)
                .await
                .expect("grudge step should succeed");
            if rep.strategy.wars_declared > 0 {
                declared = true;
                break;
            }
        }
        assert!(declared, "因縁ペア (3, 4) への宣戦が発生するべき");

        let wars: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ? ORDER BY faction_a, faction_b",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(wars, vec![(3, 4)]);
    }

    #[tokio::test]
    async fn debug_bot_frontline_reinforce_preserves_painter_and_capture_updates() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        // 100x100: y=0 は海。勢力1(1..=7, 1..=5) と敵勢力2(8..=15, 1..=5)
        let w = 100usize;
        let h = 100usize;
        let mut terrain = vec![1u8; w * h];
        for x in 0..w {
            terrain[x] = 0;
        }
        let mut board = Board::from_terrain(w, h, &terrain);
        for y in 1..=5 {
            for x in 1..=7 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 1;
                c.color_id = 1;
                c.layers = 1;
                board.cell_painters[y * w + x] = 99;
            }
            for x in 8..=15 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 2;
                c.color_id = 2;
                c.layers = 1;
                board.cell_painters[y * w + x] = 88;
            }
        }
        board.cells[3 * w + 2].set_core(true);
        board.cells[3 * w + 14].set_core(true);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        {
            let guard = state.board.read();
            let chunks = guard.extract_chunks_bytes_with_diffs(&[(7, 1, guard.cells[w + 7])]);
            let pchunks = guard.extract_painter_chunks_bytes_with_diffs(&[(7, 1, 99), (8, 1, 88)]);
            let mut tx = db::begin_immediate(&state.pool).await.unwrap();
            db::save_chunks_in_tx(&mut tx, season_id, &chunks).await.unwrap();
            db::save_painter_chunks_in_tx(&mut tx, season_id, &pchunks).await.unwrap();
            tx.commit().await.unwrap();
        }
        for (fid, name) in [(1i64, "防衛A"), (2i64, "敵B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', ?, ?, 1, '2026')",
            )
            .bind(fid).bind(format!("u{fid}")).bind(if fid == 1 { 500i64 } else { 0i64 }).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        let mut db_conn = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
        drop(db_conn);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 931,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 10,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Defensive);
            rt.personalities.insert(2, profile::BotPersonality::Aggressive);
        }

        let rep = run_step(&state).await.expect("tactical step should succeed");
        assert!(rep.tactics.frontline_reinforces >= 1);
        assert!(rep.tactics.port_captures >= 1);

        // 前線補強された (7, 1) は層が増え、元の塗り主 99 を維持する
        {
            let board_guard = state.board.read();
            assert!(board_guard.cells[w + 7].layers >= 2);
            assert_eq!(board_guard.painter_at(7, 1), 99);
            // 奪取された (8, 1) は塗り主が実行者 1 に更新される
            assert_eq!(board_guard.cells[w + 8].faction_id, 1);
            assert_eq!(board_guard.painter_at(8, 1), 1);
        }
        // 実行者 1 の AP が消費されている
        let ap_after: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        assert!(ap_after < 500);
        // DB 上の塗り主チャンクからも元の塗り主 99 と奪取後 1 が維持される
        let mut reloaded = Board::from_terrain(w, h, &terrain);
        let painter_rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT chunk_id, data FROM cell_painter_chunks WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        for (cid, data) in painter_rows {
            reloaded.load_painter_chunk_bytes(cid as usize, &data).unwrap();
        }
        assert_eq!(reloaded.painter_at(7, 1), 99);
        assert_eq!(reloaded.painter_at(8, 1), 1);
    }

    #[tokio::test]
    async fn debug_bot_aggressive_switches_target_rect_to_new_protectorate_enemy() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let w = 100usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        // 勢力1 (宗主・Aggressive): x=1..20, y=1..20, 中核(5,5)
        for y in 1..20 {
            for x in 1..20 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 1;
                c.color_id = 1;
            }
        }
        board.cells[5 * w + 5].set_core(true);
        // 勢力2 (保護国): x=1..20, y=20..35, 中核(19, 25)
        for y in 20..35 {
            for x in 1..20 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 2;
                c.color_id = 2;
            }
        }
        board.cells[25 * w + 19].set_core(true);
        // 旧敵勢力3: x=20..35, y=1..15, 中核(30, 8)
        for y in 1..15 {
            for x in 20..35 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 3;
                c.color_id = 3;
            }
        }
        board.cells[8 * w + 30].set_core(true);
        // 新敵勢力4: x=20..40, y=20..40, 中核(35, 35)（最初は保護国中核に隣接させない）
        for y in 20..40 {
            for x in 20..40 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 4;
                c.color_id = 4;
            }
        }
        board.cells[35 * w + 35].set_core(true);
        // 保護国中核 (19, 25) の東隣 (20, 25) は中立にしておく
        board.cells[25 * w + 20].faction_id = 0;
        board.cells[25 * w + 20].color_id = 0;

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "宗主A"), (2, "保護B"), (3, "旧敵C"), (4, "新敵D")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid).bind(format!("u{fid}")).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO protectorates (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
             VALUES (?, 1, 2, '2026')",
        )
        .bind(season_id).execute(&state.pool).await.unwrap();
        let mut db_conn = state.pool.acquire().await.unwrap();
        for (a, b) in [(1i64, 3i64), (1, 4), (2, 4)] {
            crate::db::wars::declare(&mut db_conn, season_id, a, b, "2026").await.unwrap();
        }
        drop(db_conn);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 932,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
        }

        // 1ステップ目: 領土が少ない旧敵3の中核 (30, 8) 周辺矩形を targeted に設定
        let rep1 = run_step(&state).await.expect("step 1");
        assert!(rep1.strategy.strategy_updates >= 1);
        let t1: String = sqlx::query_scalar("SELECT auto_paint_targets FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        assert!(t1.contains("\"x1\":27") && t1.contains("\"y1\":5"), "targets1={t1}");

        // 2ステップ目: 新敵4が保護国中核 (19, 25) に隣接すると、目標矩形が (35, 35) 周辺へ切り替わる
        {
            let mut guard = state.board.write();
            guard.cells[25 * w + 20].faction_id = 4;
            guard.cells[25 * w + 20].color_id = 4;
        }
        let rep2 = run_step(&state).await.expect("step 2");
        assert!(rep2.strategy.strategy_updates >= 1);
        let t2: String = sqlx::query_scalar("SELECT auto_paint_targets FROM users WHERE id = 1")
            .fetch_one(&state.pool).await.unwrap();
        assert!(t2.contains("\"x1\":32") && t2.contains("\"y1\":32"), "targets2={t2}");

        // 3ステップ目: 同条件での再実行は無更新
        let rep3 = run_step(&state).await.expect("step 3");
        assert_eq!(rep3.strategy.strategy_updates, 0);
    }

    #[tokio::test]
    async fn debug_bot_ceasefire_accept_clears_reverse_and_marks_notifications_read() {
        let state = setup_n_faction_state(3).await;
        let season_id = state.current_season_id();
        for fid in 1..=3i64 {
            sqlx::query(
                "INSERT OR IGNORE INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        let mut db_conn = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
        crate::db::wars::declare(&mut db_conn, season_id, 2, 3, "2026").await.unwrap();
        drop(db_conn);

        // 1<->2 の双方向提案 + 通知、および別ペア 3->2 の未処理通知を仕込む
        sqlx::query(
            "INSERT INTO ceasefire_proposals (season_id, from_faction_id, to_faction_id, proposed_by, created_at, expires_tick, effective_tick)
             VALUES (?, 1, 2, 1, '2026', 50, 60), (?, 2, 1, 2, '2026', 50, 60)",
        )
        .bind(season_id).bind(season_id).execute(&state.pool).await.unwrap();
        for (uid, target_fid) in [(2i64, 1i64), (1, 2), (2, 3)] {
            sqlx::query(
                "INSERT INTO user_notifications (season_id, user_id, kind, title, message, action_kind, action_target_id, is_read, created_at)
                 VALUES (?, ?, 'ceasefire', '停戦提案', 'msg', 'ceasefire_offer', ?, 0, '2026')",
            )
            .bind(season_id).bind(uid).bind(target_fid).execute(&state.pool).await.unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 951,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Defensive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
            rt.personalities.insert(3, profile::BotPersonality::Aggressive);
        }

        let rep = run_step(&state).await.expect("accept step");
        assert_eq!(rep.strategy.ceasefires_scheduled, 1);

        // 双方提案は両方消え、停戦予約は 1 件のみ
        let rem_props: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ceasefire_proposals WHERE season_id = ?",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(rem_props, 0);
        let sched_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM ceasefire_schedules WHERE season_id = ?",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(sched_cnt, 1);

        // 1<->2 の通知は両方既読、別提案 3->2 の通知は未読を維持
        let read_12: Vec<i64> = sqlx::query_scalar(
            "SELECT is_read FROM user_notifications WHERE season_id = ? AND action_target_id IN (1, 2) ORDER BY user_id",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(read_12, vec![1, 1]);
        let read_3: i64 = sqlx::query_scalar(
            "SELECT is_read FROM user_notifications WHERE season_id = ? AND action_target_id = 3",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(read_3, 0);
    }

    #[tokio::test]
    async fn debug_bot_ceasefire_respects_reject_cooldown_and_allows_after_expiry() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let w = 100usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..h {
            for x in 0..w {
                let fid: u16 = if y < 80 { 1 } else { 2 };
                let c = &mut board.cells[y * w + x];
                c.faction_id = fid;
                c.color_id = fid as u8;
            }
        }
        board.cells[10 * w + 10].set_core(true);
        board.cells[90 * w + 10].set_core(true);
        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "覇権A"), (2i64, "小国B")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        let mut db_conn = state.pool.acquire().await.unwrap();
        crate::db::wars::declare(&mut db_conn, season_id, 1, 2, "2026").await.unwrap();
        drop(db_conn);

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 952,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 1.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 0.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Aggressive);
            rt.personalities.insert(2, profile::BotPersonality::Defensive);
        }

        // 1回目: 拒絶され、ceasefire_reject_cooldown に (2, 1) が記録される
        let rep1 = run_step(&state).await.expect("first reject");
        assert_eq!(rep1.strategy.ceasefires_proposed, 1);
        assert_eq!(rep1.strategy.ceasefires_rejected, 1);
        assert!(state.ceasefire_reject_cooldown.contains_key(&(2, 1)));

        // 2回目: クールダウン直後は再提案しない
        let rep2 = run_step(&state).await.expect("cooldown active");
        assert_eq!(rep2.strategy.ceasefires_proposed, 0);

        // クールダウン期限切れ相当にすると再提案できる
        state.ceasefire_reject_cooldown.insert(
            (2, 1),
            Instant::now()
                - std::time::Duration::from_secs(crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS + 1),
        );
        let rep3 = run_step(&state).await.expect("after cooldown");
        assert_eq!(rep3.strategy.ceasefires_proposed, 1);
        assert_eq!(rep3.strategy.ceasefires_rejected, 1);
    }

    #[tokio::test]
    async fn debug_bot_alliance_transfer_and_kick_emit_user_notifications() {
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let w = 100usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..10 {
            for x in 0..10 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 1;
                c.color_id = 1;
            }
        }
        for y in 0..50 {
            for x in 10..30 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 2;
                c.color_id = 2;
            }
        }
        for y in 80..90 {
            for x in 80..90 {
                let c = &mut board.cells[y * w + x];
                c.faction_id = 3;
                c.color_id = 3;
            }
        }
        board.cells[0].set_core(true);
        board.cells[25 * w + 20].set_core(true);
        board.cells[85 * w + 85].set_core(true);

        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name) in [(1i64, "盟主A"), (2, "強国B"), (3, "孤立C")] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, '2026')",
            )
            .bind(fid).bind(season_id).bind(name).bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', 100, ?, 1, '2026')",
            )
            .bind(fid).bind(format!("u{fid}")).bind(fid)
            .execute(&state.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid).bind(fid)
            .execute(&state.pool).await.unwrap();
        }
        sqlx::query("INSERT INTO alliances(id, season_id, name, color_id) VALUES (1, ?, '北方同盟', 100)")
            .bind(season_id).execute(&state.pool).await.unwrap();
        for (fid, des) in [(1i64, 1i64), (2, 0), (3, 0)] {
            sqlx::query("INSERT INTO alliance_members(season_id, alliance_id, faction_id, designated) VALUES (?, 1, ?, ?)")
                .bind(season_id).bind(fid).bind(des).execute(&state.pool).await.unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 953,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 0.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                alliance_manage_prob: 1.0,
                protectorate_prob: 0.0,
                protectorate_release_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            },
        );
        {
            let mut rt = state.debug_bot.lock();
            rt.personalities.insert(1, profile::BotPersonality::Expansionist);
            rt.personalities.insert(2, profile::BotPersonality::Aggressive);
            rt.personalities.insert(3, profile::BotPersonality::Expansionist);
        }

        // 1回目: 盟主委譲通知が新盟主メンバー (uid=2) に保存される
        let rep1 = run_step(&state).await.expect("transfer step");
        assert_eq!(rep1.strategy.alliances_transferred, 1);
        let t_titles: Vec<String> = sqlx::query_scalar(
            "SELECT title FROM user_notifications WHERE season_id = ? AND user_id = 2",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(t_titles, vec!["盟主交代".to_string()]);

        // 2回目: 除名通知が除名勢力メンバー (uid=3) に保存され、クールダウンは付かない
        let rep2 = run_step(&state).await.expect("kick step");
        assert_eq!(rep2.strategy.alliances_kicked, 1);
        let k_titles: Vec<String> = sqlx::query_scalar(
            "SELECT title FROM user_notifications WHERE season_id = ? AND user_id = 3",
        )
        .bind(season_id).fetch_all(&state.pool).await.unwrap();
        assert_eq!(k_titles, vec!["同盟除名".to_string()]);
        let cd_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM alliance_cooldowns WHERE season_id = ? AND faction_id = 3",
        )
        .bind(season_id).fetch_one(&state.pool).await.unwrap();
        assert_eq!(cd_cnt, 0);
    }

    #[tokio::test]
    async fn debug_bot_develops_core_without_cell_diffs_and_updates_dev_version() {
        // 陸地すべてを勢力 1 が占領した盤面（cell_diffs は常に空になる）
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for y in 0..100 {
            for x in 0..100 {
                let idx = board.idx(x, y);
                board.cells[idx].faction_id = 1;
                board.cells[idx].color_id = 1;
                board.cell_development[idx] = 1;
                if x == 10 && y == 10 {
                    board.cells[idx].set_core(true);
                }
            }
        }
        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();

        sqlx::query(
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
             VALUES (1, ?, '王国A', 1, 1, 0, -50, '2026')",
        )
        .bind(season_id)
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
             VALUES (1, 'u1', 'h', 500, 1, 1, '2026')",
        )
        .execute(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
             VALUES (1, 1, 0, '2026', 0, 0)",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        let before_dev_ver = state.dev_snapshot_version.load(std::sync::atomic::Ordering::Acquire);
        let mut rx = state.broadcast_diff_tx.subscribe();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 11,
                max_tactical_actions_per_step: 1,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );

        let report = run_step(&state).await.expect("develop step should succeed");
        assert_eq!(report.tactics.developments, 1);
        assert_eq!(report.tactical_actions, 1);
        assert_eq!(state.board.read().development_at(10, 10), 2);
        assert!(state.dev_snapshot_version.load(std::sync::atomic::Ordering::Acquire) > before_dev_ver);
        assert!(rx.try_recv().is_ok(), "dev_diffs が配信されるべき");

        let ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(ap, 400, "開発度 1 -> 2 は 100 AP を消費する");

        let saved_dev_chunks: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM cell_development_chunks WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert!(saved_dev_chunks >= 1, "開発度チャンクが DB 保存されるべき");
    }

    #[tokio::test]
    async fn debug_bot_triggers_distribute_ap_during_war_when_points_sufficient() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        let dist_cost = state.current_game_rules().point_ap_distribution_cost;
        let dist_ticks = state.current_game_rules().point_ap_distribution_ticks;
        let ap_cfg = state.current_ap_config();
        let (min_total, max_total) =
            crate::board::ap_distribution_range(ap_cfg.refill_min, ap_cfg.refill_max, dist_ticks);
        let max_ap = state.effective_ap_bounds_at(chrono::Utc::now()).0;

        for (fid, name, pts, ap) in [
            (1i64, "王国A", dist_cost + 50_000, 10i64),
            (2i64, "帝国B", 0i64, max_ap),
        ] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, ap_grant_cooldown_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .bind(pts)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', ?, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(ap)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
                .await
                .unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 3,
                max_tactical_actions_per_step: 0,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );

        let report = run_step(&state).await.expect("refill step should succeed");
        assert_eq!(report.strategy.ap_refills_triggered, 1);

        let (pts, cd): (i64, i64) = sqlx::query_as(
            "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(pts, 50_000);
        assert_eq!(
            cd,
            i64::from(state.current_game_rules().point_ap_grant_cooldown_ticks)
        );
        let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let expected_lo = (10 + min_total).min(max_ap);
        let expected_hi = (10 + max_total).min(max_ap);
        assert!(
            (expected_lo..=expected_hi).contains(&u1_ap),
            "u1_ap={u1_ap} should be in {expected_lo}..={expected_hi}"
        );

        // 勢力通知履歴に「AP均等配布」が保存されていること
        let notifs: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT user_id, kind, title FROM user_notifications WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(
            notifs,
            vec![(1, "faction".to_string(), "AP均等配布".to_string())]
        );
    }

    #[tokio::test]
    async fn debug_bot_refill_notification_rolls_back_on_tx_failure() {
        let state = setup_test_state().await;
        let season_id = state.current_season_id();
        let refill_cost = state.current_game_rules().point_ap_distribution_cost;

        for (fid, name, pts, ap) in [
            (1i64, "王国A", refill_cost + 50_000, 10i64),
            (2i64, "帝国B", 0i64, 100i64),
        ] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, ap_grant_cooldown_ticks, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, ?, 0, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .bind(pts)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', ?, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(ap)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 1, 2, "2026")
                .await
                .unwrap();
        }

        // user_notifications への INSERT を失敗させるトリガで TX ロールバックを検証
        sqlx::query(
            "CREATE TRIGGER fail_notif_insert
             BEFORE INSERT ON user_notifications
             BEGIN
                 SELECT RAISE(ABORT, 'injected notification failure');
             END;",
        )
        .execute(&state.pool)
        .await
        .unwrap();

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 3,
                max_tactical_actions_per_step: 0,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );
        let err = run_step(&state).await.expect_err("should rollback on notif failure");
        assert!(err.contains("経済アクション失敗"), "unexpected error: {err}");

        let (pts, cd): (i64, i64) = sqlx::query_as(
            "SELECT points, ap_grant_cooldown_ticks FROM factions WHERE id = 1",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(pts, refill_cost + 50_000, "ロールバック時はポイント減算されない");
        assert_eq!(cd, 0, "ロールバック時はクールダウンが設定されない");
        let notif_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(notif_cnt, 0, "ロールバック時は通知も残らない");
    }

    #[test]
    fn debug_bot_deficit_faction_prioritizes_core_development() {
        let mut board = Board::from_terrain(100, 100, &vec![1u8; 100 * 100]);
        for y in 0..100 {
            for x in 0..100 {
                let idx = board.idx(x, y);
                let fid = if x < 50 { 1u16 } else { 2u16 };
                board.cells[idx].faction_id = fid;
                board.cells[idx].color_id = fid as u8;
                board.cell_development[idx] = 1;
                if (x == 10 && y == 50) || (x == 90 && y == 50) {
                    board.cells[idx].set_core(true);
                }
            }
        }
        let summary = BoardSummary::from_board(&board);
        let wars = HashSet::new();
        let subjects = HashMap::new();
        let personalities = HashMap::new();
        let mut economy_by_fid = HashMap::new();
        economy_by_fid.insert(
            1u16,
            crate::board::FactionEconomySnapshot {
                income: 10,
                upkeep: 100,
                tribute_delta: 0,
                net: -90,
            },
        );
        economy_by_fid.insert(
            2u16,
            crate::board::FactionEconomySnapshot {
                income: 100,
                upkeep: 10,
                tribute_delta: 0,
                net: 90,
            },
        );
        let mut faction_points = HashMap::new();
        faction_points.insert(1u16, -50);
        faction_points.insert(2u16, 1000);
        let cost_cfg = state_cost_cfg_default();
        let econ_ctx = tactics::TacticalEconomyContext {
            max_development: 5,
            cost_cfg: &cost_cfg,
            economy_by_fid: &economy_by_fid,
            faction_points: &faction_points,
            max_actor_ap_by_fid: None,
        };
        let mut rng = profile::BotRng::new(77);
        let (cands, _) = tactics::collect_tactical_candidates_with_economy(
            &board,
            &summary,
            &wars,
            &subjects,
            5,
            &personalities,
            Some(&econ_ctx),
            &mut rng,
            Instant::now() + std::time::Duration::from_secs(5),
            32,
        );
        let dev_cands: Vec<_> = cands
            .iter()
            .filter(|c| matches!(c.reason, tactics::TacticalReason::CoreDevelop))
            .collect();
        assert_eq!(dev_cands.len(), 2);
        assert_eq!(dev_cands[0].fid, 1, "赤字勢力の中核開発が黒字勢力より優先されるべき");
        assert!(dev_cands[0].score > dev_cands[1].score);
    }

    fn state_cost_cfg_default() -> crate::board::CostConfig {
        crate::board::CostConfig::default()
    }

    #[tokio::test]
    async fn debug_bot_unaffordable_dev_cores_do_not_starve_eastern_frontline() {
        // 幅 500x100: 西側各行に AP 不足の勢力 1 の Lv1 中核を多数配置し、
        // 東側に AP 十分な勢力 2 と勢力 3 の交戦前線を配置する。
        let pool = db::init_memory_db().await.unwrap();
        let mut cfg = Config::from_env();
        cfg.dev_mode = true;
        cfg.static_dir = PathBuf::new();

        let w = 500usize;
        let h = 100usize;
        let mut board = Board::from_terrain(w, h, &vec![1u8; w * h]);
        for y in 0..h {
            for x in 0..w {
                let idx = board.idx(x, y);
                board.cell_development[idx] = 1;
                if x < 200 {
                    board.cells[idx].faction_id = 1;
                    board.cells[idx].color_id = 1;
                    if x < 10 {
                        board.cells[idx].set_core(true);
                    }
                } else if x < 350 {
                    board.cells[idx].faction_id = 2;
                    board.cells[idx].color_id = 2;
                    if x == 349 && y == 50 {
                        board.cells[idx].set_core(true);
                    }
                } else {
                    board.cells[idx].faction_id = 3;
                    board.cells[idx].color_id = 3;
                    if x == 352 && y == 50 {
                        board.cells[idx].set_core(true);
                    }
                }
            }
        }
        let state = AppState::new(cfg, pool, board, MapGenParams::default_with_seed(1), 1);
        let season_id = state.current_season_id();
        for (fid, name, pts, ap) in [
            (1i64, "西国A", -100i64, 50i64),  // 開発費(100 AP)未満
            (2i64, "東国B", 0i64, 500i64),
            (3i64, "東国C", 0i64, 500i64),
        ] {
            sqlx::query(
                "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, protection_remaining_ticks, points, created_at)
                 VALUES (?, ?, ?, ?, ?, 0, ?, '2026')",
            )
            .bind(fid)
            .bind(season_id)
            .bind(name)
            .bind(fid)
            .bind(fid)
            .bind(pts)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO users (id, username, password_hash, ap, faction_id, auto_paint_enabled, created_at)
                 VALUES (?, ?, 'h', ?, ?, 1, '2026')",
            )
            .bind(fid)
            .bind(format!("u{}", fid))
            .bind(ap)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO faction_members (faction_id, user_id, is_vice_leader, joined_at, joined_tick, joined_gen)
                 VALUES (?, ?, 0, '2026', 0, 0)",
            )
            .bind(fid)
            .bind(fid)
            .execute(&state.pool)
            .await
            .unwrap();
        }
        {
            let mut db = state.pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
                .await
                .unwrap();
        }

        update_config(
            &state,
            DebugBotConfig {
                mode: DebugBotMode::Tactical,
                seed: 5,
                step_budget_ms: 1000,
                ..Default::default()
            },
        );
        let report = run_step(&state).await.expect("step should succeed");
        let u1_ap: i64 = sqlx::query_scalar("SELECT ap FROM users WHERE id = 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(u1_ap, 50, "AP 不足の勢力 1 は開発を実行できない");
        {
            let board = state.board.read();
            for y in 0..h {
                for x in 0..10 {
                    assert_eq!(board.development_at(x, y), 1, "勢力 1 の中核は開発されない");
                }
            }
        }
        assert!(
            report.tactical_actions >= 1,
            "西側の開発不能中核で候補枠を埋めず、東側の戦術が実行されるべき"
        );
        assert!(
            report.tactics.core_defenses >= 1,
            "東側の前線防衛が実行されるべき"
        );
    }

    #[tokio::test]
    async fn debug_bot_economy_cache_reuses_unchanged_and_recomputes_on_change() {
        let state = setup_test_state().await;
        let mut cache = StepEconomyCache::new();
        assert_eq!(cache.computed_count, 0);

        let wars = HashSet::new();
        let prots: Vec<(u16, u16)> = Vec::new();
        let first = cache.get_or_compute(&state, &wars, &prots).clone();
        assert_eq!(cache.computed_count, 1);

        // 同一入力なら再計算されない
        let second = cache.get_or_compute(&state, &wars, &prots).clone();
        assert_eq!(cache.computed_count, 1);
        assert_eq!(first, second);

        // 保護関係が変われば再計算される
        let prots_changed = vec![(1u16, 2u16)];
        let third = cache.get_or_compute(&state, &wars, &prots_changed).clone();
        assert_eq!(cache.computed_count, 2);
        assert_eq!(cache.last_protectorates, prots_changed);
        assert!(third.get(&1).is_some());

        // 戦争が変われば再計算される
        let mut wars_changed = HashSet::new();
        wars_changed.insert((1u16, 2u16));
        let _fourth = cache.get_or_compute(&state, &wars_changed, &prots_changed);
        assert_eq!(cache.computed_count, 3);
        assert_eq!(cache.last_wars, wars_changed);
    }

    #[tokio::test]
    async fn debug_bot_diplomacy_event_tick_captured_after_ceasefires_not_before() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        // 同じ盤面・設定で「境界をまたがない対照」と「停戦ステップ後に境界をまたぐケース」を比較する。
        for cross_boundary in [false, true] {
            let state = setup_multi_faction_state().await;
            let season_id = state.current_season_id();
            let rules = state.current_game_rules();
            let interval_secs = i64::from(rules.tick_interval_minutes.max(1)) * 60;
            let base_time = chrono::Utc::now();
            let before_tick = state.tick_number_at(base_time);
            let after_time = base_time + chrono::Duration::seconds(interval_secs);
            let after_tick = state.tick_number_at(after_time);
            assert!(
                after_tick > before_tick,
                "fixed clocks must straddle an automatic tick boundary: before={before_tick}, after={after_tick}"
            );

            // membership_clock の ticks を表示用 Tick と明確に別値へ設定し、混同されないことも確認する。
            sqlx::query("UPDATE membership_clock SET ticks = 99 WHERE id = 1")
                .execute(&state.pool)
                .await
                .unwrap();

            // 1 と 2 が共通の敵 3 と交戦中 -> 同盟結成イベントが保存される。
            {
                let mut db = state.pool.acquire().await.unwrap();
                crate::db::wars::declare(&mut db, season_id, 1, 3, "2026")
                    .await
                    .unwrap();
                crate::db::wars::declare(&mut db, season_id, 2, 3, "2026")
                    .await
                    .unwrap();
            }

            let summary = {
                let board = state.board.read();
                strategy::BoardSummary::from_board(&board)
            };
            let config = DebugBotConfig {
                mode: DebugBotMode::Full,
                seed: 101,
                war_declare_prob: 0.0,
                ally_join_prob: 0.0,
                ceasefire_prob: 0.0,
                alliance_prob: 1.0,
                alliance_join_prob: 0.0,
                alliance_leave_prob: 0.0,
                diplomacy_interval_steps: 1,
                max_tactical_actions_per_step: 0,
                ..Default::default()
            };
            let personalities = std::collections::HashMap::new();
            let mut rng = profile::BotRng::new(101);
            let mut report = strategy::StrategyStepReport::default();

            let calls = Arc::new(AtomicUsize::new(0));
            let crossed = Arc::new(AtomicBool::new(cross_boundary));
            let calls_c = Arc::clone(&calls);
            let crossed_c = Arc::clone(&crossed);
            let state_ref = &state;

            let mut tx = crate::db::begin_immediate(&state.pool).await.unwrap();
            let empty_economy = std::collections::HashMap::new();
            let empty_points = std::collections::HashMap::new();
            strategy::run_dynamic_diplomacy_step_with_ev_tick(
                &state,
                &mut tx,
                season_id,
                &summary,
                &empty_economy,
                &empty_points,
                &config,
                &personalities,
                &mut rng,
                &[],
                &mut report,
                move || {
                    calls_c.fetch_add(1, Ordering::SeqCst);
                    let now = if crossed_c.load(Ordering::SeqCst) {
                        after_time
                    } else {
                        base_time
                    };
                    state_ref.tick_number_at(now)
                },
            )
            .await
            .expect("dynamic diplomacy step should succeed");
            tx.commit().await.unwrap();

            assert_eq!(calls.load(Ordering::SeqCst), 1, "event tick must be sampled once");
            assert_eq!(report.alliances_formed, 1);

            let expected_tick = i64::from(if cross_boundary { after_tick } else { before_tick });
            let rows: Vec<(String, i64)> = sqlx::query_as(
                "SELECT kind, tick_number FROM timelapse_events
                 WHERE season_id = ? AND kind IN ('alliance_formed', 'alliance_joined')
                 ORDER BY id ASC",
            )
            .bind(season_id)
            .fetch_all(&state.pool)
            .await
            .unwrap();
            assert!(!rows.is_empty(), "expected alliance timelapse events");
            for (kind, tick_number) in rows {
                assert_ne!(tick_number, 99, "event tick must not use membership_clock ticks ({kind})");
                assert_eq!(
                    tick_number, expected_tick,
                    "cross_boundary={cross_boundary}: {kind} recorded unexpected tick"
                );
            }
        }
    }
}

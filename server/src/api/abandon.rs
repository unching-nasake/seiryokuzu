use super::*;
use crate::board::{
    compute_board_economy, find_unsupplied_clusters_with_abandoned_mask,
    find_unsupplied_clusters_with_port_seas, normalize_and_validate_spans,
    plan_supply_tick_sync_after_cell_changes, war_pair_u16, Board, Cell, CostConfig,
    GameRulesConfig, SeaSupplySupport, UnsuppliedClusterKind,
};
use crate::protocol::encode_dev_diff_batch;
use std::collections::HashSet;

const PUBLIC_LOG_UPDATED_EVENT_JSON: &str = r#"{"type":"public_log_updated"}"#;

#[derive(Deserialize)]
pub struct AbandonPreviewPayload {
    pub spans: Vec<[u16; 3]>,
}

#[derive(Deserialize)]
pub struct AbandonConfirmPayload {
    pub spans: Vec<[u16; 3]>,
    pub preview_token: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AbandonPreviewSummary {
    pub abandonable_count: usize,
    pub skipped_core_count: usize,
    pub skipped_encircled_count: usize,
    pub skipped_other_count: usize,
    pub current_upkeep: i64,
    pub after_upkeep: i64,
    pub upkeep_delta: i64,
    pub newly_isolated_count: usize,
    pub warning_isolation: bool,
    pub preview_token: String,
}

struct AbandonEvaluation {
    summary: AbandonPreviewSummary,
    abandonable_indices: Vec<usize>,
}

fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
}

fn compute_abandon_preview_token(
    season_id: i64,
    map_generation: u64,
    faction_id: u16,
    abandonable_indices: &[usize],
    current_upkeep: i64,
    after_upkeep: i64,
    newly_isolated_count: usize,
) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    fnv1a_update(&mut hash, &season_id.to_le_bytes());
    fnv1a_update(&mut hash, &map_generation.to_le_bytes());
    fnv1a_update(&mut hash, &faction_id.to_le_bytes());
    fnv1a_update(&mut hash, &(abandonable_indices.len() as u64).to_le_bytes());
    for &idx in abandonable_indices {
        fnv1a_update(&mut hash, &(idx as u64).to_le_bytes());
    }
    fnv1a_update(&mut hash, &current_upkeep.to_le_bytes());
    fnv1a_update(&mut hash, &after_upkeep.to_le_bytes());
    fnv1a_update(&mut hash, &(newly_isolated_count as u64).to_le_bytes());
    format!("{hash:016x}")
}

#[allow(clippy::too_many_arguments)]
fn evaluate_abandonment_on_board(
    board: &Board,
    season_id: i64,
    map_generation: u64,
    faction_id: u16,
    spans: &[[u16; 3]],
    wars: &HashSet<(u16, u16)>,
    support: Option<&SeaSupplySupport>,
    cost_cfg: &CostConfig,
    rules: &GameRulesConfig,
) -> AbandonEvaluation {
    let width = board.width;
    let height = board.height;
    let topo = board.get_or_build_terrain_topology();

    // 包囲判定は常に実行し、完全包囲中の占領地は放棄不可（非包囲の補給切れは放棄可）とする
    let before_clusters = find_unsupplied_clusters_with_port_seas(
        &board.cells,
        width,
        height,
        topo.as_ref(),
        wars,
        None,
        support,
        true,
    );
    let mut encircled_indices: HashSet<usize> = HashSet::new();
    let mut before_unsupplied: HashSet<usize> = HashSet::new();
    for cluster in before_clusters {
        if cluster.owner_faction_id != faction_id {
            continue;
        }
        let is_encircled = matches!(cluster.kind, UnsuppliedClusterKind::Encircled { .. });
        for idx in cluster.cells {
            before_unsupplied.insert(idx);
            if is_encircled {
                encircled_indices.insert(idx);
            }
        }
    }

    let mut abandonable_indices: Vec<usize> = Vec::new();
    let mut skipped_core_count = 0usize;
    let mut skipped_encircled_count = 0usize;
    let mut skipped_other_count = 0usize;
    let mut seen: HashSet<usize> = HashSet::new();

    for &[y_u16, x1_u16, x2_u16] in spans {
        let y = y_u16 as usize;
        let x1 = x1_u16 as usize;
        let x2 = x2_u16 as usize;
        if y >= height || x1 > x2 || x2 >= width {
            continue;
        }
        for x in x1..=x2 {
            let idx = board.idx(x, y);
            if !seen.insert(idx) {
                continue;
            }
            let cell = board.cells[idx];
            if !cell.is_land() || cell.faction_id != faction_id {
                skipped_other_count += 1;
            } else if cell.is_core() {
                skipped_core_count += 1;
            } else if encircled_indices.contains(&idx) {
                skipped_encircled_count += 1;
            } else {
                abandonable_indices.push(idx);
            }
        }
    }
    abandonable_indices.sort_unstable();

    let mut target_factions = HashSet::new();
    target_factions.insert(faction_id);
    let current_upkeep = compute_board_economy(
        &board.cells,
        &board.cell_development,
        width,
        height,
        Some(topo.as_ref()),
        wars,
        &[],
        cost_cfg,
        rules,
        None,
        Some(&target_factions),
        false,
    )
    .by_faction
    .get(&faction_id)
    .map_or(0, |s| s.upkeep);

    let (after_upkeep, newly_isolated_count) = if abandonable_indices.is_empty() {
        (current_upkeep, 0usize)
    } else {
        let abandoned_mask: HashSet<usize> = abandonable_indices.iter().copied().collect();
        let after_upkeep = compute_board_economy(
            &board.cells,
            &board.cell_development,
            width,
            height,
            Some(topo.as_ref()),
            wars,
            &[],
            cost_cfg,
            rules,
            Some(&abandoned_mask),
            Some(&target_factions),
            false,
        )
        .by_faction
        .get(&faction_id)
        .map_or(0, |s| s.upkeep);

        let after_clusters = find_unsupplied_clusters_with_abandoned_mask(
            &board.cells,
            width,
            height,
            topo.as_ref(),
            wars,
            None,
            support,
            true,
            Some(&abandoned_mask),
        );
        let mut newly_isolated = 0usize;
        for cluster in after_clusters {
            if cluster.owner_faction_id != faction_id {
                continue;
            }
            for idx in cluster.cells {
                if !abandoned_mask.contains(&idx) && !before_unsupplied.contains(&idx) {
                    newly_isolated += 1;
                }
            }
        }
        (after_upkeep, newly_isolated)
    };

    let upkeep_delta = after_upkeep.saturating_sub(current_upkeep);
    let preview_token = compute_abandon_preview_token(
        season_id,
        map_generation,
        faction_id,
        &abandonable_indices,
        current_upkeep,
        after_upkeep,
        newly_isolated_count,
    );

    AbandonEvaluation {
        summary: AbandonPreviewSummary {
            abandonable_count: abandonable_indices.len(),
            skipped_core_count,
            skipped_encircled_count,
            skipped_other_count,
            current_upkeep,
            after_upkeep,
            upkeep_delta,
            newly_isolated_count,
            warning_isolation: newly_isolated_count > 0,
            preview_token,
        },
        abandonable_indices,
    }
}

pub(super) async fn load_supply_diplomacy_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<(HashSet<(u16, u16)>, Option<SeaSupplySupport>), sqlx::Error> {
    let extinct_rows: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM factions WHERE season_id = ? AND is_extinct != 0",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let extinct: HashSet<u16> = extinct_rows
        .into_iter()
        .filter_map(|id| u16::try_from(id).ok())
        .collect();
    let war_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT faction_a, faction_b FROM diplomacy_wars WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut wars = HashSet::with_capacity(war_rows.len());
    for (a, b) in war_rows {
        if let (Ok(ua), Ok(ub)) = (u16::try_from(a), u16::try_from(b)) {
            if ua != 0 && ub != 0 && ua != ub && !extinct.contains(&ua) && !extinct.contains(&ub) {
                wars.insert(war_pair_u16(ua, ub));
            }
        }
    }
    let support = if !wars.is_empty() {
        Some(crate::db::support::load_in_tx(&mut **tx, season_id, &extinct).await?)
    } else {
        None
    };
    Ok((wars, support))
}

async fn load_abandon_wars_and_support(
    pool: &sqlx::SqlitePool,
    season_id: i64,
) -> Result<(HashSet<(u16, u16)>, Option<SeaSupplySupport>), sqlx::Error> {
    let extinct = crate::db::wars::load_extinct_faction_ids(pool, season_id).await?;
    let war_rows = crate::db::wars::load_pairs(pool, season_id).await?;
    let mut wars = HashSet::with_capacity(war_rows.len());
    for (a, b) in war_rows {
        if let (Ok(ua), Ok(ub)) = (u16::try_from(a), u16::try_from(b)) {
            if ua != 0 && ub != 0 && ua != ub && !extinct.contains(&ua) && !extinct.contains(&ub) {
                wars.insert(war_pair_u16(ua, ub));
            }
        }
    }
    let support = if !wars.is_empty() {
        Some(crate::db::support::load(pool, season_id, &extinct).await?)
    } else {
        None
    };
    Ok((wars, support))
}

fn verify_abandon_actor(headers: &HeaderMap, uid: i64, faction_id: i64) -> Result<(), Response> {
    if let Some(raw) = headers.get("x-expected-user-id") {
        let ok = raw
            .to_str()
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .is_some_and(|v| v == uid);
        if !ok {
            return Err(api_err(
                StatusCode::CONFLICT,
                "操作アカウントが変更されました。再読み込みしてください",
            ));
        }
    }
    super::verify_faction_update_actor(headers, uid, faction_id)
}

/// 選択範囲の占領地放棄プレビューを返す（勢力主・副主限定）
pub async fn preview_abandon_territory(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<AbandonPreviewPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(r) = ensure_active_phase(state.current_phase(), "占領地の放棄") {
        return r;
    }

    let season_id = state.current_season_id();
    let role = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    if let Err(r) = verify_abandon_actor(&headers, uid, role.faction_id) {
        return r;
    }
    if role.faction_id != faction_id
        || role.leader_user_id.is_none()
        || (!role.is_leader && !role.is_vice_leader)
    {
        return api_err(StatusCode::FORBIDDEN, "占領地を放棄する権限がありません");
    }
    let extinct_row: Option<i64> = match sqlx::query_scalar(
        "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(v) => v,
        Err(e) => return api_internal_err("勢力状態確認失敗", e),
    };
    match extinct_row {
        None => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Some(v) if v != 0 => {
            return api_err(StatusCode::CONFLICT, "滅亡した勢力では占領地を放棄できません")
        }
        Some(_) => {}
    }

    let (board_width, board_height, map_gen) = {
        let board = state.board.read();
        (
            board.width,
            board.height,
            state.map_generation.load(Ordering::Acquire),
        )
    };
    let normalized_spans = match normalize_and_validate_spans(&payload.spans, board_width, board_height) {
        Ok(s) => s,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    if normalized_spans.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, "放棄する範囲を選択してください");
    }

    let Ok(diag_permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "盤面評価処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let (wars, support) = match load_abandon_wars_and_support(&state.pool, season_id).await {
        Ok(v) => v,
        Err(e) => return api_internal_err("放棄プレビュー用の戦争・同盟情報取得失敗", e),
    };
    let cost_cfg = state.current_cost_config();
    let rules = state.current_game_rules();
    let board_arc = Arc::clone(&state.board);
    let eval = match tokio::task::spawn_blocking(move || {
        let _permit = diag_permit;
        let board = board_arc.read();
        evaluate_abandonment_on_board(
            &board,
            season_id,
            map_gen,
            fid_u16,
            &normalized_spans,
            &wars,
            support.as_ref(),
            &cost_cfg,
            &rules,
        )
    })
    .await
    {
        Ok(ev) => ev,
        Err(e) => return api_internal_err("放棄プレビュー計算失敗", e),
    };

    Json(eval.summary).into_response()
}

/// 確認済みプレビューに基づき占領地を一括放棄する（勢力主・副主限定）
pub async fn confirm_abandon_territory(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<AbandonConfirmPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    if payload.preview_token.trim().is_empty() {
        return api_err(StatusCode::BAD_REQUEST, "確認トークンが必要です");
    }

    run_uncancellable_mutation(async move {
        if let Err(r) = ensure_active_phase(state.current_phase(), "占領地の放棄") {
            return r;
        }
        let snapshot_season = state.current_season_id();
        let snapshot_map_gen = state.map_generation.load(Ordering::Acquire);
        let (board_width, board_height) = {
            let board = state.board.read();
            (board.width, board.height)
        };
        let normalized_spans =
            match normalize_and_validate_spans(&payload.spans, board_width, board_height) {
                Ok(s) => s,
                Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
            };
        if normalized_spans.is_empty() {
            return api_err(StatusCode::BAD_REQUEST, "放棄する範囲を選択してください");
        }

        let (snapshot_wars, snapshot_support) =
            match load_abandon_wars_and_support(&state.pool, snapshot_season).await {
                Ok(v) => v,
                Err(e) => return api_internal_err("放棄実行用の戦争・同盟情報取得失敗", e),
            };
        let snapshot_cost_cfg = state.current_cost_config();
        let snapshot_rules = state.current_game_rules();

        // 重い補給クラスタ・維持費前後評価・差分作成は共通操作ロックおよび DB 書込 TX の外で計算する
        let board_arc = Arc::clone(&state.board);
        let state_for_eval = Arc::clone(&state);
        let spans_for_eval = normalized_spans.clone();
        let wars_for_eval = snapshot_wars.clone();
        let support_for_eval = snapshot_support.clone();
        let expected_token = payload.preview_token.clone();
        let (snapshot_board_ver, eval, precomputed_plan) = match tokio::task::spawn_blocking(
            move || {
                let board = board_arc.read();
                let board_ver = state_for_eval.snapshot_version.load(Ordering::Acquire);
                let eval = evaluate_abandonment_on_board(
                    &board,
                    snapshot_season,
                    snapshot_map_gen,
                    fid_u16,
                    &spans_for_eval,
                    &wars_for_eval,
                    support_for_eval.as_ref(),
                    &snapshot_cost_cfg,
                    &snapshot_rules,
                );
                let plan = if !eval.abandonable_indices.is_empty()
                    && eval.summary.preview_token == expected_token
                {
                    let mut changed_cells: Vec<(u16, u16, Cell)> =
                        Vec::with_capacity(eval.abandonable_indices.len());
                    let mut changed_coords: Vec<(u16, u16)> =
                        Vec::with_capacity(eval.abandonable_indices.len());
                    let mut painter_diffs: Vec<(u16, u16, u32)> = Vec::new();
                    let mut dev_diffs: Vec<(u16, u16, u8)> = Vec::new();
                    for &idx in &eval.abandonable_indices {
                        let x = (idx % board.width) as u16;
                        let y = (idx / board.width) as u16;
                        let mut next = board.cells[idx];
                        // 旧中核履歴 (old_core_faction / old_core_ttl) は元の期限まで維持する
                        next.faction_id = 0;
                        next.color_id = 0;
                        next.layers = 0;
                        next.set_core(false);
                        next.set_assimilation_ticks(0);
                        changed_cells.push((x, y, next));
                        changed_coords.push((x, y));
                        if board.cell_painters[idx] != 0 {
                            painter_diffs.push((x, y, 0));
                        }
                        if board.cell_development[idx] != 0 {
                            dev_diffs.push((x, y, 0));
                        }
                    }
                    Some((changed_cells, changed_coords, painter_diffs, dev_diffs))
                } else {
                    None
                };
                (board_ver, eval, plan)
            },
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return api_internal_err("放棄確定の事前評価失敗", e),
        };

        #[cfg(test)]
        {
            let hook = state.abandon_plan_hook.lock().take();
            if let Some((ready, resume)) = hook {
                ready.notify_one();
                resume.notified().await;
            }
        }
        let action_guard = state.action_mutex.lock().await;
        if let Err(r) = ensure_active_phase(state.current_phase(), "占領地の放棄") {
            return r;
        }
        let season_id = state.current_season_id();
        let map_gen = state.map_generation.load(Ordering::Acquire);
        let rules = state.current_game_rules();
        let cost_cfg = state.current_cost_config();

        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("占領地放棄TX開始失敗", e),
        };
        if let Err(resp) = verify_write_session(&mut tx, &headers, uid).await {
            return resp;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), "占領地の放棄") {
            return r;
        }
        let role = match fetch_user_faction_role_ex(&mut *tx, season_id, uid).await {
            Ok(r) => r,
            Err(resp) => return resp,
        };
        if let Err(r) = verify_abandon_actor(&headers, uid, role.faction_id) {
            return r;
        }
        if role.faction_id != faction_id
            || role.leader_user_id.is_none()
            || (!role.is_leader && !role.is_vice_leader)
        {
            return api_err(StatusCode::FORBIDDEN, "占領地を放棄する権限がありません");
        }

        let extinct_row: Option<(i64, Option<i64>)> = match sqlx::query_as(
            "SELECT is_extinct, (SELECT suzerain_faction_id FROM protectorates
             WHERE season_id = f.season_id AND protectorate_faction_id = f.id)
             FROM factions f WHERE id = ? AND season_id = ?",
        )
        .bind(faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(v) => v,
            Err(e) => return api_internal_err("勢力状態確認失敗", e),
        };
        let suzerain = match extinct_row {
            None => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
            Some((v, _)) if v != 0 => {
                return api_err(StatusCode::CONFLICT, "滅亡した勢力では占領地を放棄できません")
            }
            Some((_, suzerain)) => suzerain,
        };

        let snapshot_matches = season_id == snapshot_season
            && map_gen == snapshot_map_gen
            && state.snapshot_version.load(Ordering::Acquire) == snapshot_board_ver
            && cost_cfg == snapshot_cost_cfg
            && rules == snapshot_rules;
        if !snapshot_matches {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "盤面または設定が変化したため、内容を再確認してください",
                    "code": "abandon_preview_changed",
                })),
            )
                .into_response();
        }
        let (cur_wars, cur_support) =
            match load_supply_diplomacy_in_tx(&mut tx, season_id).await {
            Ok(v) => v,
            Err(e) => return api_internal_err("放棄確定用の外交状態再照合失敗", e),
        };
        if cur_wars != snapshot_wars || cur_support != snapshot_support {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "外交状況が変化したため、内容を再確認してください",
                    "code": "abandon_preview_changed",
                })),
            )
                .into_response();
        }
        if eval.abandonable_indices.is_empty() {
            return api_err(StatusCode::BAD_REQUEST, "放棄可能な占領地が選択されていません");
        }
        if eval.summary.preview_token != payload.preview_token {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "盤面または補給状況が変化したため、内容を再確認してください",
                    "code": "abandon_preview_changed",
                    "preview": eval.summary,
                })),
            )
                .into_response();
        }

        let Some((changed_cells, changed_coords, painter_diffs, dev_diffs)) =
            precomputed_plan
        else {
            return api_err(StatusCode::CONFLICT, "盤面または補給状況が変化したため、内容を再確認してください");
        };
        let (fresh, chunk_payloads, painter_payloads, dev_payloads, sync_plan) = {
            let board = state.board.read();
            // セル版が不変でも Tick で包囲・補給経過が進む。経過に依存する計画だけ排他内で作る。
            let sync_plan = plan_supply_tick_sync_after_cell_changes(
                &board, &changed_cells, &cur_wars, cur_support.as_ref(),
                rules.supply_cut_abandon_ticks > 0,
            );
            let chunk_payloads = board.extract_chunks_bytes_with_diffs(&changed_cells);
            let painter_payloads = board.extract_painter_chunks_bytes_with_diffs(&painter_diffs);
            let dev_payloads = board.extract_development_chunks_bytes_with_diffs(&dev_diffs);
            (eval.summary, chunk_payloads, painter_payloads, dev_payloads, sync_plan)
        };

        if let Err(e) = crate::db::save_chunks_in_tx(&mut tx, season_id, &chunk_payloads).await {
            return api_internal_err("占領地放棄チャンク保存失敗", e);
        }
        if let Err(e) =
            crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &painter_payloads).await
        {
            return api_internal_err("占領地放棄塗り手チャンク保存失敗", e);
        }
        if let Err(e) =
            crate::db::save_development_chunks_in_tx(&mut tx, season_id, &dev_payloads).await
        {
            return api_internal_err("占領地放棄開発度チャンク保存失敗", e);
        }

        let mut removed_enc = sync_plan.removed.clone();
        if !sync_plan.upserts.is_empty() {
            let upsert_ids: HashSet<usize> =
                sync_plan.upserts.iter().map(|&(idx, _)| idx).collect();
            removed_enc.retain(|idx| !upsert_ids.contains(idx));
        }
        if let Err(e) =
            crate::db::delete_encirclement_cells_in_tx(&mut tx, season_id, &removed_enc).await
        {
            return api_internal_err("占領地放棄の補給切れ削除失敗", e);
        }
        if let Err(e) =
            crate::db::upsert_encirclement_cells_in_tx(&mut tx, season_id, &sync_plan.upserts).await
        {
            return api_internal_err("占領地放棄の補給切れ更新失敗", e);
        }

        let abandoned_count = fresh.abandonable_count as i64;
        let remaining_territory: i64 = match sqlx::query_scalar(
            "UPDATE factions SET territory_count = MAX(0, territory_count - ?) WHERE id = ? AND season_id = ? RETURNING territory_count",
        )
        .bind(abandoned_count)
        .bind(faction_id)
        .bind(season_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(v) => v,
            Err(e) => return api_internal_err("占領地放棄の領土数更新失敗", e),
        };

        let auto_cancelled_cessions = match crate::api::invalidate_transferred_cessions(
            &mut tx,
            season_id,
            &state,
            fid_u16,
            &changed_coords,
            remaining_territory == 0,
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return api_internal_err("占領地放棄に伴う割譲自動解消失敗", e),
        };
        let mut auto_cancel_notifs = Vec::new();
        for item in &auto_cancelled_cessions {
            item.append_notifications(&mut auto_cancel_notifs);
        }
        if !auto_cancel_notifs.is_empty() {
            if let Err(e) = crate::db::insert_user_notifications_in_tx(
                &mut tx,
                season_id,
                &auto_cancel_notifs,
            )
            .await
            {
                return api_internal_err("占領地放棄に伴う自動解消割譲の通知履歴保存失敗", e);
            }
        }

        let highlight_spans = crate::db::compress_cells_to_spans(&changed_coords);
        let highlight_json = crate::db::serialize_highlight_spans(&highlight_spans);
        let summary_text = if fresh.newly_isolated_count > 0 {
            format!(
                "占領地 {}マス放棄（補給切れ{}マス）",
                fresh.abandonable_count, fresh.newly_isolated_count
            )
        } else {
            format!("占領地 {}マス放棄", fresh.abandonable_count)
        };
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(
                season_id,
                uid,
                &role.username,
                faction_id,
                "faction",
                &summary_text,
            )
            .with_cells(highlight_json.as_deref()),
        )
        .await
        {
            return api_internal_err("占領地放棄ログ記録失敗", e);
        }

        let saved: Vec<_> = chunk_payloads.iter().map(|(cid,_)| *cid).collect();
        if let Err(e) = state.commit_painted_chunks(tx, season_id, map_gen, &saved).await {
            return api_internal_err("占領地放棄TXコミット失敗", e);
        }

        // DB コミット成功後にメモリ盤面を更新し、同一 board.write() 内で版番号を進めて整合性を保つ
        let saved_painter_cids: Vec<usize> = painter_payloads.iter().map(|(cid, _)| *cid).collect();
        let saved_dev_cids: Vec<usize> = dev_payloads.iter().map(|(cid, _)| *cid).collect();
        let chunk_count = changed_cells.len().div_ceil(4000).max(1) as u64;
        let (start_ver, dev_ver) = {
            let mut board = state.board.write();
            let mut dirty_cids: Vec<usize> = Vec::new();
            for &(x, y, next) in &changed_cells {
                let ux = x as usize;
                let uy = y as usize;
                let idx = board.idx(ux, uy);
                board.cells[idx] = next;
                dirty_cids.push(board.chunk_id(ux, uy));
            }
            for &(x, y, _) in &painter_diffs {
                board.set_painter_in_place(x as usize, y as usize, 0);
            }
            if !saved_painter_cids.is_empty() {
                board.clear_painter_chunk_dirty_ids(&saved_painter_cids);
            }
            for &(x, y, _) in &dev_diffs {
                board.set_development_in_place(x as usize, y as usize, 0);
            }
            if !saved_dev_cids.is_empty() {
                board.clear_development_chunk_dirty_ids(&saved_dev_cids);
            }
            board.apply_supply_tick_sync_in_place(&sync_plan);
            if !removed_enc.is_empty() {
                board.remove_encirclement_cleared_cells(&removed_enc);
            }
            dirty_cids.sort_unstable();
            dirty_cids.dedup();
            board.mark_index_dirty_ids(&dirty_cids);
            // 放棄した自勢力の港・沿岸接続が変わり得るため、対象勢力のみ発進港海域キャッシュ版を進める
            state.bump_encirclement_port_seas_for_factions(&[fid_u16]);
            let (sv, _) = state.bump_board_version_n(chunk_count);
            let dv = if !dev_diffs.is_empty() {
                Some(state.bump_dev_version())
            } else {
                None
            };
            (sv, dv)
        };

        state.clear_snapshot_cache();
        if dev_ver.is_some() {
            state.clear_dev_snapshot_cache();
        }
        state.invalidate_factions_cache();
        state.invalidate_encirclement_cache();

        if changed_cells.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
            state.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
        } else {
            for (i, chunk) in changed_cells.chunks(4000).enumerate() {
                state.broadcast_diff_frame(encode_cell_diff_batch(start_ver + i as u64, chunk));
            }
        }
        if let Some(dv) = dev_ver {
            if dev_diffs.len() <= crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                state.broadcast_diff_frame(encode_dev_diff_batch(dv, &dev_diffs));
            }
        }

        if !removed_enc.is_empty() || !state.board.read().cell_encirclement.is_empty() {
            state.broadcast_event_frame(encode_event_json(r#"{"type":"encirclement_changed"}"#));
        }
        let mut affected = vec![faction_id];
        if rules.protectorate_point_tribute_pct > 0 {
            affected.extend(suzerain);
        }
        let pts_ev = serde_json::json!({
            "type": "faction_points_updated",
            "affected_faction_ids": affected,
            "faction_id": faction_id,
        });
        state.broadcast_event_frame(encode_event_json(&pts_ev.to_string()));
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        crate::api::dispatch_auto_cancelled_cessions_live(&state, &auto_cancelled_cessions);
        drop(action_guard);

        Json(serde_json::json!({
            "ok": true,
            "abandoned_count": fresh.abandonable_count,
            "skipped_core_count": fresh.skipped_core_count,
            "skipped_encircled_count": fresh.skipped_encircled_count,
            "skipped_other_count": fresh.skipped_other_count,
            "current_upkeep": fresh.current_upkeep,
            "after_upkeep": fresh.after_upkeep,
            "upkeep_delta": fresh.upkeep_delta,
            "newly_isolated_count": fresh.newly_isolated_count,
            "warning_isolation": fresh.warning_isolation,
        }))
        .into_response()
    })
    .await
}

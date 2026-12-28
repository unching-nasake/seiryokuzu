use super::*;

mod ceasefire_detail;

#[derive(Default)]
struct TermSnapshot {
    version: (u64, i64, u64),
    cessions: std::collections::BTreeMap<usize, crate::db::ceasefire_terms::CessionTermEval>,
    deltas: std::collections::HashMap<i64, (i64, i64)>,
    connectivity: std::collections::BTreeMap<usize, Result<(), String>>,
}

#[cfg(test)]
#[tokio::test]
async fn ceasefire_snapshot_counts_only_transferable_cells_and_detects_generation_change() {
    use crate::db::ceasefire_terms::CeasefireTerm;
    let mut board = crate::board::Board::from_terrain(1000, 500, &vec![1; 500_000]);
    for (i, fid) in [(0, 1), (1, 3), (2, 1), (3, 2)] {
        board.cells[i].faction_id = fid;
        board.cells[i].layers = 1;
        board.cells[i].set_core(i != 2);
    }
    let terms = [CeasefireTerm::Cession {
        from_faction_id: 1, to_faction_id: 2, spans: vec![[0, 1, 2]],
        cell_count: 2, core_count: 1, bbox: None,
    }, CeasefireTerm::Protectorate { suzerain_faction_id: 1, protectorate_faction_id: 2 }];
    let state = Arc::new(AppState::new(super::tests::isolated_config(),
        crate::db::init_memory_db().await.unwrap(), board,
        crate::map_gen::MapGenParams::default_with_seed(1), 1));
    let only = evaluate_terms(&state, &terms[..1], false, false).await.unwrap();
    assert!(only.deltas.is_empty());
    assert_eq!(only.cessions[&0].eval.active_cell_count, 1);
    let both = evaluate_terms(&state, &terms, true, false).await.unwrap();
    assert_eq!(both.deltas[&1], (-1, 0));
    assert_eq!(both.deltas[&2], (1, 0));
    let mut lost = terms[0].clone();
    if let CeasefireTerm::Cession { spans, .. } = &mut lost { *spans = vec![[0, 1, 1]]; }
    let reverse = CeasefireTerm::Cession {
        from_faction_id: 2, to_faction_id: 1, spans: (100..200).map(|y| [y, 0, 999]).collect(),
        cell_count: 100_000, core_count: 0, bbox: None,
    };
    let invalid = [lost, reverse, terms[1].clone()];
    let rejected = evaluate_terms(&state, &invalid, false, false).await.unwrap();
    assert!(rejected.cessions[&0].block_reason.is_some());
    assert_eq!(rejected.cessions.len(), 1);
    assert!(rejected.connectivity.is_empty());
    let detail = evaluate_terms(&state, &invalid, true, false).await.unwrap();
    assert_eq!(detail.cessions.len(), 2);
    assert_eq!(detail.connectivity.len(), 1);
    state.map_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    assert_ne!(both.version, term_version(&state));
}

fn term_version(state: &AppState) -> (u64, i64, u64) {
    use std::sync::atomic::Ordering::Acquire;
    (state.map_generation.load(Acquire), state.persistent_board_generation.load(Acquire),
     state.snapshot_version.load(Acquire))
}

/// ひとつの盤面読取で詳細・順位差分・保護国接続を評価する。
async fn evaluate_terms(
    state: &AppState, terms: &[crate::db::ceasefire_terms::CeasefireTerm],
    detail: bool, scheduled: bool,
) -> Result<TermSnapshot, Response> {
    use crate::db::ceasefire_terms::{self as ct, CeasefireTerm as Term};
    let rank = terms.iter().any(|t| matches!(t, Term::Protectorate { .. }));
    if !rank && !terms.iter().any(|t| matches!(t, Term::Cession { .. })) {
        return Ok(TermSnapshot { version: term_version(state), ..Default::default() });
    }
    let permit = state.encirclement_diag_sem.clone().try_acquire_owned().map_err(|_| {
        api_err(StatusCode::SERVICE_UNAVAILABLE, "盤面評価処理が混雑しています。少し待ってから再試行してください")
    })?;
    let live_board = state.board.clone();
    let version = term_version(state);
    let terms = terms.to_vec();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let board = live_board.read();
        let mut out = TermSnapshot { version, ..Default::default() };
        let mut totals = std::collections::HashMap::new();
        for (i, term) in terms.iter().enumerate() {
            if let Term::Cession { from_faction_id: from, to_faction_id: to, spans, .. } = term {
                let (a, b) = (u16::try_from(*from).unwrap_or(0), u16::try_from(*to).unwrap_or(0));
                let mut res = ct::evaluate_cession_term_on_board(&board, a, b, spans, detail, scheduled);
                ct::check_total_cessions(&mut totals, *from, &mut res);
                // 承認では最初の失効理由だけを返す。詳細表示は全条件を評価する。
                if !detail && !scheduled && res.block_reason.is_some() {
                    out.cessions.insert(i, res);
                    return out;
                }
                if rank && res.block_reason.is_none() && !res.already_owned_by_target {
                    let cells = i64::from(res.eval.active_cell_count);
                    let donor = out.deltas.entry(*from).or_default();
                    donor.0 -= cells;
                    donor.1 -= i64::from(res.eval.active_core_count);
                    out.deltas.entry(*to).or_default().0 += cells;
                }
                out.cessions.insert(i, res);
            }
        }
        if rank {
            let overrides = ct::build_cession_overrides_from_terms(&board, &terms);
            for (i, term) in terms.iter().enumerate() {
                if let Term::Protectorate { suzerain_faction_id, protectorate_faction_id } = term {
                    out.connectivity.insert(i, ct::check_protectorate_connectivity_with_overrides(
                        &board, *suzerain_faction_id, *protectorate_faction_id, &overrides,
                    ));
                }
            }
        }
        out
    }).await.map_err(|e| api_internal_err("停戦条件の盤面評価失敗", e))
}
mod ceasefire_write;

pub use ceasefire_detail::{get_joint_ceasefire, get_ceasefire_proposal, get_scheduled_ceasefire};
pub use ceasefire_write::{cancel_ceasefire, propose_ceasefire, respond_ceasefire};
#[cfg(test)]
pub use ceasefire_write::{
    CeasefireProposePayload, CeasefireRespondPayload,
    CEASEFIRE_TERMS_DISPLAY_VERSION_POINT_TRANSFER,
};
pub(in crate::api) use ceasefire_write::{proposal_window, prepare_terms, finish_terms};

// ============================================================
// 外交（戦争・停戦提案・停戦承認）API
// ============================================================

/// diplomacy_wars の1行から (侵略側ID, 防衛側ID) を解決する。
/// 未設定または faction_a / faction_b と不整合な場合は (None, None) を返す。
pub(crate) fn resolve_war_sides(
    faction_a: i64,
    faction_b: i64,
    attacker_faction_id: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    match attacker_faction_id {
        Some(att) if att == faction_a && faction_a != faction_b => {
            (Some(faction_a), Some(faction_b))
        }
        Some(att) if att == faction_b && faction_a != faction_b => {
            (Some(faction_b), Some(faction_a))
        }
        _ => (None, None),
    }
}

pub async fn get_diplomacy(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    const DIPLOMACY_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);
    let mut season_id = state.current_season_id();

    // 認証トークンがある場合は season_lifecycle_lock.read 配下で単一の読み取りTXを開始してセッションを照会し、
    // 認証済みなら確定シーズン・公開外交・本人向け招待・割譲提案をすべて同一スナップショットから取得する（本人情報は共有キャッシュに入れない）。
    // TX開始失敗(500)とセッション照会失敗(503)を区別する。
    let auth_tx_and_uid = if super::extract_token(&headers).is_some() {
        let lifecycle_guard = state.season_lifecycle_lock.read().await;
        let locked_season_id = state.current_season_id();
        let mut tx = match state.pool.begin().await {
            Ok(tx) => tx,
            Err(e) => return api_internal_err("外交一覧読み取りTX開始失敗", e),
        };
        let resolved_uid =
            match super::auth_api::resolve_optional_session_in_tx(&mut tx, &headers).await {
                Ok(uid) => uid,
                Err(r) => return r,
            };
        resolved_uid.map(|uid| (lifecycle_guard, locked_season_id, uid, tx))
    } else {
        None
    };

    let mut points_generation = None;
    let (
        public_data,
        resolved_uid,
        caller_fid,
        remaining_ticks,
        invites,
        requests,
        generation,
        cession_rows,
        mut prot_remaining_ticks,
        protectorate_proposals,
        caller_ceasefire_terms,
        caller_ceasefire_schedules,
        point_proposals,
    ) =
        if let Some((_lifecycle_guard, locked_season_id, uid, mut tx)) = auth_tx_and_uid {
            season_id = locked_season_id;
            points_generation = Some(state.persistent_board_generation.load(Ordering::Acquire).to_string());
            let map_generation = state.map_generation.load(Ordering::Acquire);
            let data = match load_diplomacy_public_in_tx(&mut tx, season_id, map_generation).await {
                Ok(d) => Arc::new(d),
                Err((msg, e)) => return api_internal_err(msg, e),
            };
            let (caller_fid, remaining_ticks, invites) =
                match super::alliances::caller_alliance_data(&mut *tx, season_id, uid).await {
                    Ok(d) => d,
                    Err(e) => return api_internal_err("ユーザー勢力と同盟情報の取得失敗", e),
                };
            let (prot_remaining_ticks, protectorate_proposals) =
                match super::protectorates::caller_protectorate_data(&mut tx, season_id, caller_fid).await {
                    Ok(d) => d,
                    Err(e) => return api_internal_err("保護国提案情報の取得失敗", e),
                };
            let generation = match state.current_entity_generation_in_executor(&mut *tx).await {
                Ok(g) => g,
                Err(e) => return api_internal_err("盤面世代の取得失敗", e),
            };
            let requests = match super::alliances::visible_requests(&mut tx, season_id, caller_fid).await {
                Ok(r) => r,
                Err(e) => return api_internal_err("同盟加盟申請の取得失敗", e),
            };
            let cession_rows = if caller_fid > 0 {
                match sqlx::query(
                    "SELECT id, from_faction_id, to_faction_id, direction, mode, cell_count, core_count, bbox_json, created_at FROM cession_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?) ORDER BY id DESC",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("割譲提案一覧取得失敗", e),
                }
            } else {
                Vec::new()
            };
            let (caller_ceasefire_terms, caller_ceasefire_schedules) = if caller_fid > 0 {
                let term_rows: Vec<(i64, String)> = match sqlx::query_as(
                    "SELECT id, terms_json FROM ceasefire_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("停戦提案条件一覧取得失敗", e),
                };
                let mut terms_map = std::collections::HashMap::with_capacity(term_rows.len());
                for (pid, raw) in term_rows {
                    match crate::db::ceasefire_terms::parse_terms_json_strict(&raw) {
                        Ok(parsed) if !parsed.is_empty() => {
                            let version = crate::db::ceasefire_terms::terms_version_token(&raw);
                            terms_map.insert(
                                pid,
                                (crate::db::ceasefire_terms::summarize_terms(&parsed), version),
                            );
                        }
                        Ok(_) => {}
                        Err(_) => {
                            let version = crate::db::ceasefire_terms::terms_version_token(&raw);
                            terms_map.insert(pid, (Vec::new(), version));
                        }
                    }
                }
                let sched_rows: Vec<(i64, i64, i64, String)> = match sqlx::query_as(
                    "SELECT sender, recipient, effective_tick - ticks AS effective_in, terms_json
                     FROM ceasefire_schedules CROSS JOIN membership_clock
                     WHERE season_id = ? AND war_id = 0 AND (sender = ? OR recipient = ?)",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("停戦予定条件一覧取得失敗", e),
                };
                let schedules: Vec<serde_json::Value> = sched_rows
                    .into_iter()
                    .map(|(sender, recipient, effective_in, raw)| {
                        let terms = match crate::db::ceasefire_terms::parse_terms_json_strict(&raw) {
                            Ok(parsed) => crate::db::ceasefire_terms::summarize_terms(&parsed),
                            Err(_) => Vec::new(),
                        };
                        serde_json::json!({
                            "sender": sender,
                            "recipient": recipient,
                            "effective_in": effective_in,
                            "terms": terms,
                        })
                    })
                    .collect();
                (terms_map, schedules)
            } else {
                (std::collections::HashMap::new(), Vec::new())
            };
            let point_proposals = if caller_fid > 0 {
                let pt_rows: Vec<(i64, i64, i64, i64, String, String, String)> = match sqlx::query_as(
                    "SELECT p.id, p.from_faction_id, p.to_faction_id, p.amount, p.created_at, f1.name, f2.name
                     FROM point_transfer_proposals p
                     JOIN factions f1 ON f1.id = p.from_faction_id AND f1.season_id = p.season_id AND f1.is_extinct = 0
                     JOIN factions f2 ON f2.id = p.to_faction_id AND f2.season_id = p.season_id AND f2.is_extinct = 0
                     WHERE p.season_id = ? AND (p.from_faction_id = ? OR p.to_faction_id = ?)
                     ORDER BY p.id DESC",
                )
                .bind(season_id)
                .bind(caller_fid)
                .bind(caller_fid)
                .fetch_all(&mut *tx)
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return api_internal_err("ポイント要求一覧取得失敗", e),
                };
                pt_rows
                    .into_iter()
                    .map(|(id, from_id, to_id, amount, created_at, from_name, to_name)| {
                        serde_json::json!({
                            "id": id,
                            "from_faction_id": from_id,
                            "to_faction_id": to_id,
                            "from_faction_name": from_name,
                            "to_faction_name": to_name,
                            "amount": amount,
                            "created_at": created_at,
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            if let Err(e) = tx.commit().await {
                return api_internal_err("外交情報読み取り終了失敗", e);
            }
            (
                data,
                Some(uid),
                caller_fid,
                remaining_ticks,
                invites,
                requests,
                Some(generation),
                cession_rows,
                prot_remaining_ticks,
                protectorate_proposals,
                caller_ceasefire_terms,
                caller_ceasefire_schedules,
                point_proposals,
            )
        } else {
            let data = if let Ok(cached) = state.read_diplomacy_cache(season_id, DIPLOMACY_CACHE_TTL) {
                cached
            } else {
                let _refresh_guard = state.diplomacy_refresh_lock.lock().await;
                season_id = state.current_season_id();
                let epoch_before = match state.read_diplomacy_cache(season_id, DIPLOMACY_CACHE_TTL) {
                    Ok(cached) => Err(cached),
                    Err(epoch) => Ok(epoch),
                };
                match epoch_before {
                    Err(cached) => cached,
                    Ok(epoch_before) => {
                        let map_generation = state.map_generation.load(Ordering::Acquire);
                        let mut read_tx = match state.pool.begin().await {
                            Ok(tx) => tx,
                            Err(e) => return api_internal_err("外交一覧読み取りTX開始失敗", e),
                        };
                        let data = match load_diplomacy_public_in_tx(&mut read_tx, season_id, map_generation).await {
                            Ok(d) => Arc::new(d),
                            Err((msg, e)) => return api_internal_err(msg, e),
                        };
                        drop(read_tx);
                        let _ = state.store_diplomacy_cache_if_fresh(
                            season_id,
                            epoch_before,
                            Arc::clone(&data),
                        );
                        data
                    }
                }
            };
            (
                data,
                None,
                0,
                0,
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
                0,
                Vec::new(),
                std::collections::HashMap::new(),
                Vec::new(),
                Vec::new(),
            )
        };
    let rules = state.current_game_rules();
    if rules.protectorate_rejoin_cooldown_ticks == 0 {
        prot_remaining_ticks = 0;
    }
    let ceasefire_proposals: Vec<_> = public_data
        .ceasefire_proposals
        .iter()
        .map(|entry| {
            let mut val = entry.clone();
            if let Some(id) = entry.get("id").and_then(|v| v.as_i64()) {
                if let Some((terms, version)) = caller_ceasefire_terms.get(&id) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("terms".to_string(), serde_json::json!(terms));
                        obj.insert("terms_version".to_string(), serde_json::json!(version));
                    }
                }
            }
            val
        })
        .collect();
    let cession_proposals: Vec<_> = cession_rows
        .into_iter()
        .map(|r| {
            let bbox: Option<[u16; 4]> = r
                .try_get::<String, _>("bbox_json")
                .ok()
                .and_then(|raw| serde_json::from_str::<Option<[u16; 4]>>(&raw).ok())
                .flatten();
            serde_json::json!({
                "id": r.get::<i64, _>("id"),
                "from_faction_id": r.get::<i64, _>("from_faction_id"),
                "to_faction_id": r.get::<i64, _>("to_faction_id"),
                "direction": r.get::<String, _>("direction"),
                "mode": r.get::<String, _>("mode"),
                "cell_count": r.get::<i64, _>("cell_count"),
                "core_count": r.get::<i64, _>("core_count"),
                "bbox": bbox,
                "created_at": r.get::<String, _>("created_at"),
            })
        })
        .collect();

    Json(serde_json::json!({
        "viewer_user_id": resolved_uid,
        "viewer_faction_id": caller_fid,
        "season_id": public_data.season_id,
        "map_generation": public_data.map_generation,
        "clock_ticks": public_data.clock_ticks,
        "campaigns": &public_data.campaigns,
        "alliances": &public_data.alliances,
        "alliance_invites": invites,
        "alliance_requests": requests,
        "alliance_generation": generation,
        "points_generation": points_generation,
        "alliance_max_members": rules.alliance_max_members,
        "ceasefire_alliance_ban_ticks": rules.ceasefire_alliance_ban_ticks,
        "alliance_rejoin_cooldown_ticks": rules.alliance_rejoin_cooldown_ticks,
        "alliance_rejoin_remaining_ticks": remaining_ticks,
        "protectorates": &public_data.protectorates,
        "protectorate_proposals": protectorate_proposals,
        "protectorate_point_tribute_pct": rules.protectorate_point_tribute_pct,
        "protectorate_max_subjects": rules.protectorate_max_subjects,
        "protectorate_suzerain_rank_limit": rules.protectorate_suzerain_rank_limit,
        "protectorate_rejoin_cooldown_ticks": rules.protectorate_rejoin_cooldown_ticks,
        "protectorate_rejoin_remaining_ticks": prot_remaining_ticks,
        "wars": &public_data.wars,
        "ceasefire_proposals": ceasefire_proposals,
        "ceasefire_schedules": caller_ceasefire_schedules,
        "truces": &public_data.truces,
        "cession_proposals": cession_proposals,
        "point_proposals": point_proposals,
    }))
    .into_response()
}


async fn load_diplomacy_public_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    map_generation: u64,
) -> Result<crate::state::CachedDiplomacyPublic, (&'static str, sqlx::Error)> {
    let clock_ticks: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id = 1")
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| ("Tickカウンタ取得失敗", e))?;
    let war_rows = sqlx::query(
        "SELECT war_id, faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, started_at,
         (SELECT effective_tick-ticks FROM ceasefire_schedules s CROSS JOIN membership_clock
           WHERE s.season_id=w.season_id AND s.war_id=0 AND sender IN (w.faction_a,w.faction_b) AND recipient IN (w.faction_a,w.faction_b)) AS effective_in
         FROM diplomacy_wars w WHERE season_id = ? ORDER BY started_at DESC, faction_a ASC, faction_b ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("戦争状態一覧取得失敗", e))?;

    let wars: Vec<_> = war_rows
        .into_iter()
        .map(|r| {
            let fa = r.get::<i64, _>("faction_a");
            let fb = r.get::<i64, _>("faction_b");
            let raw_attacker: Option<i64> = r.try_get("attacker_faction_id").ok().flatten();
            let (attacker_faction_id, defender_faction_id) =
                resolve_war_sides(fa, fb, raw_attacker);
            let faction_a_captures =
                r.try_get::<i64, _>("faction_a_captures").unwrap_or(0).max(0);
            let faction_b_captures =
                r.try_get::<i64, _>("faction_b_captures").unwrap_or(0).max(0);
            serde_json::json!({
                "faction_a": fa,
                "faction_b": fb,
                "effective_in": r.get::<Option<i64>, _>("effective_in"),
                "war_id": r.get::<Option<i64>, _>("war_id"),
                "attacker_faction_id": attacker_faction_id,
                "defender_faction_id": defender_faction_id,
                "faction_a_captures": faction_a_captures,
                "faction_b_captures": faction_b_captures,
                "started_at": r.get::<String, _>("started_at"),
            })
        })
        .collect();

    let prop_rows = sqlx::query(
        "SELECT ceasefire_proposals.id, from_faction_id, to_faction_id, created_at, expires_tick-ticks AS expires_in, effective_tick-ticks AS effective_in FROM ceasefire_proposals CROSS JOIN membership_clock WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("停戦提案一覧取得失敗", e))?;

    let proposals: Vec<_> = prop_rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "id": r.get::<i64, _>("id"),
                "from_faction_id": r.get::<i64, _>("from_faction_id"),
                "to_faction_id": r.get::<i64, _>("to_faction_id"),
                "expires_in": r.get::<i64, _>("expires_in"),
                "effective_in": r.get::<i64, _>("effective_in"),
                "created_at": r.get::<String, _>("created_at"),
            })
        })
        .collect();

    let truce_rows = sqlx::query(
        "SELECT faction_a, faction_b, remaining_ticks, started_at FROM diplomacy_truces WHERE season_id = ? AND remaining_ticks > 0 ORDER BY faction_a ASC, faction_b ASC",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| ("停戦期間一覧取得失敗", e))?;

    let truces: Vec<_> = truce_rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "faction_a": r.get::<i64, _>("faction_a"),
                "faction_b": r.get::<i64, _>("faction_b"),
                "remaining_ticks": r.get::<i64, _>("remaining_ticks"),
                "started_at": r.get::<String, _>("started_at"),
            })
        })
        .collect();

    let alliances = super::alliances::list(&mut **tx, season_id)
        .await
        .map_err(|e| ("同盟一覧取得失敗", e))?;
    let protectorates = super::protectorates::list_protectorates(&mut **tx, season_id)
        .await
        .map_err(|e| ("保護国一覧取得失敗", e))?;
    let campaigns = crate::db::wars::list(&mut **tx, season_id)
        .await
        .map_err(|e| ("参戦記録の取得失敗", e))?;

    Ok(crate::state::CachedDiplomacyPublic {
        campaigns,
        alliances,
        protectorates,
        season_id,
        map_generation,
        clock_ticks,
        cached_at: std::time::Instant::now(),
        wars,
        ceasefire_proposals: proposals,
        truces,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn load_diplomacy_public_in_tx_sees_single_consistent_snapshot() {
        let dir = std::env::temp_dir().join(format!(
            "seiryokuzu_diplomacy_snap_{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("main.db");
        let pool = crate::db::init_db(&db_path).await.unwrap();
        let now = crate::db::now_rfc3339();
        for sql in [
            "INSERT INTO factions (id, season_id, name, color_id, leader_user_id, created_at)
             VALUES (1, 1, 'A', 1, 1, '2026'), (2, 1, 'B', 2, 2, '2026')",
            "INSERT INTO alliances (id, season_id, name, color_id) VALUES (1, 1, 'AllyA', 1)",
            "INSERT INTO alliance_members (season_id, alliance_id, faction_id) VALUES (1, 1, 1)",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        {
            let mut db = pool.acquire().await.unwrap();
            crate::db::wars::declare(&mut db, 1, 1, 2, &now).await.unwrap();
        }

        // 読み取りトランザクションを開始してスナップショットを固定する
        let mut read_tx = pool.begin().await.unwrap();
        let _: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM diplomacy_wars")
            .fetch_one(&mut *read_tx)
            .await
            .unwrap();

        // 別接続で戦争終了・停戦期間開始・同盟解散を一括コミットする
        let mut write_tx = crate::db::begin_immediate(&pool).await.unwrap();
        sqlx::query("DELETE FROM diplomacy_wars WHERE season_id = 1")
            .execute(&mut *write_tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO diplomacy_truces (season_id, faction_a, faction_b, remaining_ticks, started_at) VALUES (1, 1, 2, 10, ?)")
            .bind(&now)
            .execute(&mut *write_tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM alliance_members WHERE season_id = 1")
            .execute(&mut *write_tx)
            .await
            .unwrap();
        write_tx.commit().await.unwrap();

        // 同一読み取りTXでは「戦争あり・停戦なし・同盟あり・戦役あり」の一貫した過去スナップショットが返る
        let snap_before = load_diplomacy_public_in_tx(&mut read_tx, 1, 0).await.unwrap();
        assert_eq!(snap_before.wars.len(), 1);
        assert_eq!(snap_before.truces.len(), 0);
        assert_eq!(snap_before.alliances.len(), 1);
        assert_eq!(snap_before.campaigns.len(), 1);
        drop(read_tx);

        // 新規読み取りTXでは「戦争なし・停戦あり・同盟なし・戦役なし」の最新スナップショットが返る
        let mut read_tx2 = pool.begin().await.unwrap();
        let snap_after = load_diplomacy_public_in_tx(&mut read_tx2, 1, 0).await.unwrap();
        assert_eq!(snap_after.wars.len(), 0);
        assert_eq!(snap_after.truces.len(), 1);
        assert_eq!(snap_after.alliances.len(), 0);
        assert_eq!(snap_after.campaigns.len(), 0);
        drop(read_tx2);

        pool.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

pub(super) struct JointEvaluation {
    terms: Vec<crate::db::ceasefire_terms::CeasefireTerm>,
    evaluated: TermSnapshot,
}

// 盤面走査・港の連結探索は SQLite の書き込み権を取る前に終える。
pub(super) async fn evaluate_joint_acceptance(
    state: &AppState, raw: &str, expected: &str,
) -> Result<JointEvaluation, Response> {
    use crate::db::ceasefire_terms as ct;
    let terms = ct::parse_terms_json_strict(raw).map_err(|msg| api_err(StatusCode::CONFLICT, msg))?;
    // 一括停戦は旧画面が未表示の同盟条件を承認できないよう、表示対応版を照合する。
    let expected = if terms.iter().any(|t| matches!(t,
        ct::CeasefireTerm::DisbandAlliance { .. } | ct::CeasefireTerm::AllianceBan { .. })) {
        expected.strip_prefix("v3:").unwrap_or_default()
    } else {
        expected
    };
    if expected.is_empty() || expected != ct::terms_version_token(raw) {
        return Err(api_err(StatusCode::CONFLICT, "一括停戦の条件を再確認してください"));
    }
    let evaluated = evaluate_terms(state, &terms, false, false).await?;
    if let Some(reason) = evaluated.cessions.values().find_map(|v| v.block_reason.clone()) {
        return Err(api_err(StatusCode::CONFLICT, reason));
    }
    #[cfg(test)]
    {
        let gate = state.joint_evaluation_gate.lock().take();
        if let Some((ready, resume)) = gate {
            ready.notify_one();
            resume.notified().await;
        }
    }
    Ok(JointEvaluation { terms, evaluated })
}

pub(super) async fn validate_joint_acceptance(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64, war: i64, effective: i64, evaluation: JointEvaluation,
) -> Result<(), Response> {
    use crate::db::ceasefire_terms as ct;
    let JointEvaluation { terms, evaluated } = evaluation;
    if state.current_season_id() != season || term_version(state) != evaluated.version {
        return Err(api_err(StatusCode::CONFLICT, "盤面が更新されました。停戦条件を再確認してください"));
    }
    let rules = state.current_game_rules();
    let tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1")
        .fetch_one(&mut **tx).await.map_err(|e| api_internal_err("期限確認失敗", e))?;
    ct::validate_protectorate_terms_for_schedule_with_deltas(
        tx, season, &terms, rules.protectorate_max_subjects,
        rules.protectorate_suzerain_rank_limit, (effective - tick).max(0), Some(&evaluated.deltas),
        ct::JointScope { war, signed: None },
    ).await.map_err(|e| match e {
        Ok(msg) => api_err(StatusCode::CONFLICT, msg),
        Err(e) => api_internal_err("停戦条件のDB検証失敗", e),
    })?;
    for result in evaluated.connectivity.into_values() {
        result.map_err(|msg| api_err(StatusCode::CONFLICT, msg))?;
    }
    Ok(())
}

use super::*;

#[derive(Deserialize)]
pub struct AdminRenameFactionPayload {
    pub name: String,
    #[serde(default)]
    pub expected_season_id: Option<i64>,
    #[serde(default)]
    pub entity_generation: String,
    #[serde(default)]
    pub expected_name: Option<String>,
}

pub async fn admin_rename_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<AdminRenameFactionPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();
    let max_len = state.current_faction_name_max_len();
    let name = match validate_display_name(&payload.name, 1, max_len, "勢力名") {
        Ok(n) => n,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    let (Some(expected_season_id), Some(expected_name)) =
        (payload.expected_season_id, payload.expected_name)
    else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報または対象情報が不足しているため勢力名変更を中止しました。一覧を再取得して対象を再確認してください",
        );
    };
    if payload.entity_generation.trim().is_empty() {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているため勢力名変更を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    let expected_generation = payload.entity_generation;
    run_uncancellable_mutation(async move {
    #[cfg(test)]
    state.record_admin_lock_wait();
    let action_guard = state.action_mutex.lock().await;
    let lifecycle_guard = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力名変更TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }
    let current_gen = match state.current_entity_generation_in_executor(&mut *tx).await {
        Ok(g) => g,
        Err(e) => return api_internal_err("エンティティ世代確認失敗", e),
    };
    if season_id != expected_season_id || current_gen != expected_generation {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_mismatch",
            "一覧の情報が古いため勢力名変更を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    let (old_name, cur_color_id): (String, i64) = match sqlx::query_as(
        "SELECT name, color_id FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力存在確認失敗", e),
    };
    if old_name != expected_name {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_target_mismatch",
            "勢力名が一覧取得時から変更されているため名前変更を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    let res = sqlx::query("UPDATE factions SET name = ? WHERE id = ? AND season_id = ?")
        .bind(&name)
        .bind(faction_id)
        .bind(season_id)
        .execute(&mut *tx)
        .await;
    match res {
        Ok(r) if r.rows_affected() > 0 => {
            let renamed = old_name != name;
            let member_uids = if renamed {
                if let Err(e) = crate::db::upsert_faction_history_tx(
                    &mut tx,
                    season_id,
                    faction_id,
                    &name,
                    cur_color_id,
                )
                .await
                {
                    return api_internal_err("勢力履歴名更新失敗", e);
                }
                if let Err(e) = insert_player_log(
                    &mut *tx,
                    PlayerLogInput::new(season_id, 0, "管理者", faction_id, "faction", &format!("勢力名変更「{}」→「{}」", old_name, name)),
                )
                .await
                {
                    return api_internal_err("行動ログ記録失敗", e);
                }
                match collect_faction_member_uids_ex(&mut *tx, faction_id).await {
                    Ok(uids) => uids,
                    Err(resp) => return resp,
                }
            } else {
                Vec::new()
            };
            if let Err(e) = tx.commit().await {
                return api_internal_err("勢力名変更TXコミット失敗", e);
            }
            tracing::warn!(
                "管理者監査ログ: admin_id={} が勢力名変更を実行 (faction_id={}, name={})",
                admin_id,
                faction_id,
                name
            );
            state.invalidate_factions_cache();
            let _save = (renamed && !member_uids.is_empty()).then(|| state.begin_notification_save());
            let event = serde_json::json!({
                "type": "faction_updated",
                "faction_id": faction_id,
                "name": name,
                "renamed_by_admin": renamed,
                "old_name": old_name,
            });
            state.broadcast_event_frame(encode_event_json(&event.to_string()));
            let expected_map_gen = state.map_generation.load(Ordering::Acquire);
            drop(lifecycle_guard);
            drop(action_guard);
            if renamed && !member_uids.is_empty() {
                let rename_msg = format!(
                    "管理者により所属勢力名が「{}」から「{}」に変更されました",
                    old_name, name
                );
                let should_send = {
                    let _lc = state.season_lifecycle_lock.read().await;
                    let still_same_gen = state.current_season_id() == season_id
                        && state.map_generation.load(Ordering::Acquire) == expected_map_gen;
                    if still_same_gen {
                        state.enqueue_push_to_users(
                            &member_uids,
                            "勢力名変更",
                            rename_msg.clone(),
                            "faction",
                            format!("rename-{}", faction_id),
                        );
                    }
                    still_same_gen
                };
                if should_send {
                    state
                        .persist_user_notifications_bulk_for_season_with_gen(
                            season_id,
                            Some(expected_map_gen),
                            &member_uids,
                            "faction",
                            "勢力名変更",
                            &rename_msg,
                            None,
                            None,
                            None,
                        )
                        .await;
                }
            }
            Json(serde_json::json!({ "ok": true, "name": name })).into_response()
        }
        Ok(_) => api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                api_err(StatusCode::CONFLICT, "同じ勢力名が既に存在します")
            } else {
                api_internal_err("勢力名変更失敗", e)
            }
        }
    }
    }).await
}

/// 盤面上の塗りプレイヤー記録を 0 クリアする差分とチャンクペイロードをブロッキングプールで収集する
#[allow(clippy::result_large_err)]
pub(in crate::api) async fn collect_clear_user_painter_payloads(
    state: &AppState,
    user_id: i64,
) -> Result<(Vec<(u16, u16, u32)>, Vec<(usize, Vec<u8>)>, Vec<usize>), Response> {
    let Ok(uid_u32) = u32::try_from(user_id) else {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    };
    let board_lock = std::sync::Arc::clone(&state.board);
    tokio::task::spawn_blocking(move || {
        let board = board_lock.read();
        if !board.has_painted_user(uid_u32) {
            return (Vec::new(), Vec::new(), Vec::new());
        }
        let diffs = board.collect_clear_user_painter_diffs(uid_u32);
        let payloads = board.extract_painter_chunks_bytes_with_diffs(&diffs);
        let cids: Vec<usize> = payloads.iter().map(|(c, _)| *c).collect();
        (diffs, payloads, cids)
    })
    .await
    .map_err(|e| api_internal_err("塗りプレイヤー差分収集タスク失敗", e))
}

/// 対象勢力の盤面クリア差分と影響チャンク（SQLite書き込み前準備データ）
pub(in crate::api) struct PreparedClearFactionBoard {
    pub(in crate::api) diffs: Vec<(u16, u16, crate::board::Cell)>,
    pub(in crate::api) chunk_payloads: Vec<(usize, Vec<u8>)>,
    pub(in crate::api) saved_cids: Vec<usize>,
    pub(in crate::api) painter_diffs: Vec<(u16, u16, u32)>,
    pub(in crate::api) painter_payloads: Vec<(usize, Vec<u8>)>,
    pub(in crate::api) saved_painter_cids: Vec<usize>,
    pub(in crate::api) dev_diffs: Vec<(u16, u16, u8)>,
    pub(in crate::api) dev_payloads: Vec<(usize, Vec<u8>)>,
    pub(in crate::api) saved_dev_cids: Vec<usize>,
}

/// 対象勢力の盤面セル・旧中核履歴・塗りプレイヤー記録クリア差分をTX外で事前抽出する
/// `extra_clear_uid` 指定時は該当ユーザーが他勢力領土等に塗った記録も同一スキャン内で併せてクリアする
#[allow(clippy::result_large_err)]
pub(in crate::api) async fn prepare_clear_faction_board(
    state: &AppState,
    fid_u16: u16,
    extra_clear_uid: Option<u32>,
) -> Result<PreparedClearFactionBoard, Response> {
    let board_lock = std::sync::Arc::clone(&state.board);
    let (diffs, chunk_payloads, painter_diffs, painter_payloads, dev_diffs, dev_payloads) =
        match tokio::task::spawn_blocking(move || {
            let board = board_lock.read();
            let (diffs, mut p_diffs) = board.collect_clear_faction_diffs(fid_u16, None);
            let payloads = board.extract_chunks_bytes_with_diffs(&diffs);
            if let Some(uid_u32) = extra_clear_uid {
                let extra = board.collect_clear_user_painter_diffs(uid_u32);
                if !extra.is_empty() {
                    if p_diffs.is_empty() {
                        p_diffs = extra;
                    } else {
                        let cleared_set: std::collections::HashSet<(u16, u16)> =
                            p_diffs.iter().map(|&(x, y, _)| (x, y)).collect();
                        p_diffs.extend(
                            extra
                                .into_iter()
                                .filter(|&(x, y, _)| !cleared_set.contains(&(x, y))),
                        );
                    }
                }
            }
            let p_payloads = board.extract_painter_chunks_bytes_with_diffs(&p_diffs);
            let dev_diffs: Vec<(u16, u16, u8)> = diffs
                .iter()
                .filter_map(|&(x, y, c)| {
                    (c.faction_id == 0 && board.development_at(x as usize, y as usize) != 0)
                        .then_some((x, y, 0u8))
                })
                .collect();
            let d_payloads = board.extract_development_chunks_bytes_with_diffs(&dev_diffs);
            (diffs, payloads, p_diffs, p_payloads, dev_diffs, d_payloads)
        })
        .await
        {
            Ok(res) => res,
            Err(e) => return Err(api_internal_err("勢力削除盤面差分収集タスク失敗", e)),
        };
    let saved_cids: Vec<usize> = chunk_payloads.iter().map(|(c, _)| *c).collect();
    let saved_painter_cids: Vec<usize> = painter_payloads.iter().map(|(c, _)| *c).collect();
    let saved_dev_cids: Vec<usize> = dev_payloads.iter().map(|(c, _)| *c).collect();
    Ok(PreparedClearFactionBoard {
        diffs,
        chunk_payloads,
        saved_cids,
        painter_diffs,
        painter_payloads,
        saved_painter_cids,
        dev_diffs,
        dev_payloads,
        saved_dev_cids,
    })
}

/// 事前抽出した勢力盤面クリアチャンクを同一トランザクション内で永続化する
#[allow(clippy::result_large_err)]
pub(in crate::api) async fn save_prepared_clear_faction_board_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    prepared: &PreparedClearFactionBoard,
) -> Result<(), Response> {
    if let Err(e) = crate::db::save_chunks_in_tx(tx, season_id, &prepared.chunk_payloads).await {
        return Err(api_internal_err("勢力削除チャンク保存失敗", e));
    }
    if let Err(e) =
        crate::db::save_painter_chunks_in_tx(tx, season_id, &prepared.painter_payloads).await
    {
        return Err(api_internal_err("勢力削除塗りプレイヤーチャンク保存失敗", e));
    }
    if !prepared.dev_payloads.is_empty() {
        if let Err(e) =
            crate::db::save_development_chunks_in_tx(tx, season_id, &prepared.dev_payloads).await
        {
            return Err(api_internal_err("勢力削除開発度チャンク保存失敗", e));
        }
    }
    Ok(())
}

/// DB コミット成功後にクリア差分と塗りプレイヤー記録クリア差分をインメモリ Board へ反映し、開始バージョンを返す
pub(in crate::api) fn apply_cleared_faction_board_with_painters_in_memory(
    state: &AppState,
    diffs: &[(u16, u16, crate::board::Cell)],
    saved_cids: &[usize],
    painter_diffs: &[(u16, u16, u32)],
    saved_painter_cids: &[usize],
) -> Option<u64> {
    apply_cleared_faction_board_inner(state, diffs, saved_cids, painter_diffs, saved_painter_cids, &[], &Default::default()).0
}

fn apply_cleared_faction_board_inner(
    state: &AppState,
    diffs: &[(u16, u16, crate::board::Cell)],
    saved_cids: &[usize],
    painter_diffs: &[(u16, u16, u32)],
    saved_painter_cids: &[usize],
    saved_dev_cids: &[usize],
    sync: &crate::board::SupplyTickSyncPlan,
) -> (Option<u64>, Option<u64>) {
    let mut board = state.board.write();
    board.apply_cell_diffs_in_place(diffs);
    board.apply_supply_tick_sync_in_place(sync);
    board.remove_encirclement_cleared_cells(&sync.removed);
    let mut cleared_dev_cids = Vec::new();
    for &(x, y, cell) in diffs {
        if cell.faction_id == 0 {
            let ux = x as usize;
            let uy = y as usize;
            if ux < board.width && uy < board.height {
                let idx = board.idx(ux, uy);
                if board.cell_development[idx] != 0 {
                    board.cell_development[idx] = 0;
                    cleared_dev_cids.push(board.chunk_id(ux, uy));
                }
            }
        }
    }
    let dev_ver = if !cleared_dev_cids.is_empty() || !saved_dev_cids.is_empty() {
        cleared_dev_cids.extend_from_slice(saved_dev_cids);
        cleared_dev_cids.sort_unstable();
        cleared_dev_cids.dedup();
        board.clear_development_chunk_dirty_ids(&cleared_dev_cids);
        Some(state.bump_dev_version())
    } else {
        None
    };
    if !painter_diffs.is_empty() {
        board.apply_painter_diffs_in_place(painter_diffs, saved_painter_cids);
    }
    if diffs.is_empty() {
        drop(board);
        if dev_ver.is_some() {
            state.clear_dev_snapshot_cache();
        }
        return (None, dev_ver);
    }
    board.mark_index_dirty_ids(saved_cids);
    board.clear_chunk_dirty_ids(saved_cids);
    let chunk_count = if diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
        1
    } else {
        diffs.chunks(4000).len().max(1) as u64
    };
    state.bump_encirclement_port_seas_version();
    let ver = Some(state.bump_board_version_n(chunk_count).0);
    drop(board);
    if dev_ver.is_some() {
        state.clear_dev_snapshot_cache();
    }
    (ver, dev_ver)
}

/// 開発度差分または resync 通知を全クライアントへブロードキャストする
pub(in crate::api) fn broadcast_dev_changes(
    state: &AppState,
    diffs: &[(u16, u16, u8)],
    dev_ver: u64,
    resync_already_sent: bool,
) {
    if diffs.is_empty() {
        return;
    }
    if diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
        if !resync_already_sent {
            state.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
        }
    } else {
        for chunk in diffs.chunks(4000) {
            state.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dev_ver, chunk));
        }
    }
}

/// クリア済み勢力の盤面差分または resync 通知を全クライアントへブロードキャストする
pub(in crate::api) fn broadcast_cleared_faction_board(
    state: &AppState,
    diffs: &[(u16, u16, crate::board::Cell)],
    start_ver: Option<u64>,
) {
    let Some(start_ver) = start_ver else {
        return;
    };
    broadcast_board_changes(state, diffs, start_ver);
}

pub(in crate::api) fn broadcast_board_changes(
    state: &AppState,
    diffs: &[(u16, u16, crate::board::Cell)],
    start_ver: u64,
) {
    state.clear_snapshot_cache();
    // 変更セル数が上限を超える場合は大量差分ブロードキャストを避け、スナップショット再取得を促す
    if diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
        state.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
    } else {
        for (i, chunk) in diffs.chunks(4000).enumerate() {
            let ver = start_ver + i as u64;
            state.broadcast_diff_frame(encode_cell_diff_batch(ver, chunk));
        }
    }
}

pub(in crate::api) enum Dissolution<'a> {
    Leader(i64, &'a str, &'a HeaderMap),
    Admin(&'a AdminSessionGuard),
    DeleteLeader(i64, &'a str, &'a AdminSessionGuard),
}

/// 呼び出し側で権限を検証し、操作ロックを解放するまでに盤面と通知を同期する。
pub(in crate::api) async fn dissolve_and_sync(
    state: &AppState,
    season_id: i64,
    fid: u16,
    name: &str,
    cause: Dissolution<'_>,
) -> Result<usize, Response> {
    let faction_id = i64::from(fid);
    let deleted = match cause {
        Dissolution::DeleteLeader(uid, _, _) => Some(uid),
        _ => None,
    };
    let mut resync = if let Some(uid) = deleted {
        collect_join_request_managers_ex(&state.pool, uid, season_id, Some(faction_id)).await?
    } else {
        Vec::new()
    };
    let prepared = prepare_clear_faction_board(state, fid, deleted.and_then(|id| u32::try_from(id).ok())).await?;
    let mut tx = crate::db::begin_immediate(&state.pool).await
        .map_err(|e| api_internal_err("勢力解散TX開始失敗", e))?;
    match cause {
        Dissolution::Leader(uid, _, headers) => {
            verify_write_session(&mut tx, headers, uid).await?;
            ensure_active_phase(state.current_phase(), "勢力解散")?;
        }
        Dissolution::Admin(admin_session) | Dissolution::DeleteLeader(_, _, admin_session) => {
            verify_admin_write_session_in_tx(&mut tx, state, admin_session).await?;
        }
    }
    let applicants: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM faction_join_requests WHERE faction_id = ? AND invalidated_reason IS NULL",
    ).bind(faction_id).fetch_all(&mut *tx).await
        .map_err(|e| api_internal_err("解散勢力参加申請者取得失敗", e))?;
    resync.extend(applicants.into_iter().filter(|&uid| Some(uid) != deleted));
    let ev_tick = i64::from(state.current_tick_number());
    let leader_notice = if let Dissolution::Leader(uid, _, _) = cause {
        let users = crate::api::factions::collect_faction_member_uids_except_ex(&mut *tx, faction_id, uid).await?;
        let message = format!("所属勢力「{}」が勢力主により解散されました", name);
        let rows = AppState::build_bulk_user_notifications(&users, "faction", "勢力解散", &message, None, None, None);
        crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &rows).await
            .map_err(|e| api_internal_err("勢力解散通知保存失敗", e))?;
        Some((users, message))
    } else {
        None
    };
    use crate::db::RemovalReason;
    let reason = match cause {
        Dissolution::Leader(..) => RemovalReason::Dissolved,
        Dissolution::Admin(_) => RemovalReason::AdminDeleted,
        Dissolution::DeleteLeader(..) => RemovalReason::LeaderDeleted,
    };
    crate::db::remove_faction_at_tick(&mut tx, season_id, faction_id, ev_tick, reason).await
        .map_err(|e| api_internal_err("勢力解散処理失敗", e))?;
    let (actor, username, log, dissolve_reason) = match cause {
        Dissolution::Leader(uid, username, _) => {
            crate::api::factions::set_faction_create_cooldown_tx(
                &mut tx, season_id, uid, state.current_game_rules().faction_create_cooldown_ticks,
            ).await?;
            (uid, username, format!("「{}」解散", name), "leader")
        }
        Dissolution::Admin(_) => (0, "管理者", format!("「{}」削除", name), "admin_deleted"),
        Dissolution::DeleteLeader(uid, username, _) => {
            if delete_user_records_in_tx(&mut tx, season_id, uid).await? == 0 {
                return Err(api_err(StatusCode::NOT_FOUND, "ユーザーが見つかりません"));
            }
            (0, "管理者", format!("勢力主「{}」削除により「{}」解散", username, name), "leader_deleted")
        }
    };
    let dissolve_tl_payload = serde_json::json!({
        "faction_id": faction_id,
        "name": name,
        "reason": dissolve_reason,
    });
    crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
        &mut *tx,
        season_id,
        ev_tick,
        "faction_dissolved",
        Some(faction_id),
        None,
        &dissolve_tl_payload,
        &crate::db::now_rfc3339(),
    )
    .await
    .map_err(|e| api_internal_err("タイムラプス勢力解散イベント記録失敗", e))?;
    insert_player_log(&mut *tx, PlayerLogInput::new(season_id, actor, username, faction_id, "faction", &log))
        .await.map_err(|e| api_internal_err("行動ログ記録失敗", e))?;
    save_prepared_clear_faction_board_in_tx(&mut tx, season_id, &prepared).await?;
    let sync = if state.board.read().cell_encirclement.is_empty() {
        Default::default()
    } else {
        let (wars, support) = crate::api::abandon::load_supply_diplomacy_in_tx(&mut tx, season_id)
            .await.map_err(|e| api_internal_err("解散後の外交取得失敗", e))?;
        let plan = crate::board::plan_supply_sync(
            &state.board.read(), &prepared.diffs, &wars, support.as_ref(),
            state.current_game_rules().supply_cut_abandon_ticks > 0, true,
        );
        crate::db::delete_encirclement_cells_in_tx(&mut tx, season_id, &plan.removed)
            .await.map_err(|e| api_internal_err("解散後の包囲解除失敗", e))?;
        crate::db::upsert_encirclement_cells_in_tx(&mut tx, season_id, &plan.upserts)
            .await.map_err(|e| api_internal_err("解散後の補給経過保存失敗", e))?;
        plan
    };
    state.commit_painted_chunks(
        tx, season_id, state.map_generation.load(Ordering::Acquire), &prepared.saved_cids,
    ).await.map_err(|e| api_internal_err("勢力解散TXコミット失敗", e))?;
    let (start, dev_ver) = apply_cleared_faction_board_inner(
        state,
        &prepared.diffs,
        &prepared.saved_cids,
        &prepared.painter_diffs,
        &prepared.saved_painter_cids,
        &prepared.saved_dev_cids,
        &sync,
    );
    state.invalidate_encirclement_cache();
    state.invalidate_factions_cache();
    state.clear_faction_cooldowns(faction_id);
    if let Some(uid) = deleted {
        if let Ok(id) = u32::try_from(uid) {
            state.board.write().remove_painted_user_id(id);
        }
        clear_deleted_user_runtime_state(state, uid);
        resync.sort_unstable();
        resync.dedup();
        disconnect_deleted_user_and_resync(state, uid, &resync);
    } else if !resync.is_empty() {
        state.send_event_to_users(&resync, encode_event_json(METADATA_RESYNC_EVENT_JSON));
    }
    let mut event = serde_json::json!({
        "type": "faction_deleted", "faction_id": faction_id, "name": name,
        "reason": if actor == 0 { "admin_deleted" } else { "dissolved" },
    });
    if actor != 0 {
        event["actor_user_id"] = actor.into();
    }
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    broadcast_cleared_faction_board(state, &prepared.diffs, start);
    if let Some(dv) = dev_ver {
        broadcast_dev_changes(
            state,
            &prepared.dev_diffs,
            dv,
            prepared.diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD,
        );
    }
    if let Some((users, message)) = leader_notice {
        state.enqueue_push_to_users(&users, "勢力解散", message, "faction", format!("dissolve-{faction_id}"));
    }
    Ok(prepared.diffs.len())
}

#[derive(Deserialize)]
pub struct AdminDeleteFactionPayload {
    pub entity_generation: String,
    pub expected_name: String,
}

pub async fn admin_delete_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    payload: Option<Json<AdminDeleteFactionPayload>>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();
    let fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let Some(Json(payload)) = payload else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているため勢力削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    };
    if payload.entity_generation.trim().is_empty() {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているため勢力削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    run_uncancellable_mutation(async move {
    #[cfg(test)]
    state.record_admin_lock_wait();
    let action_guard = state.action_mutex.lock().await;
    let lifecycle_guard = state.season_lifecycle_lock.read().await;
    if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
        return resp;
    }
    let current_gen = match state.current_entity_generation().await {
        Ok(g) => g,
        Err(e) => return api_internal_err("エンティティ世代確認失敗", e),
    };
    if current_gen != payload.entity_generation {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_mismatch",
            "一覧の情報が古いため勢力削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    let season_id = state.current_season_id();
    let faction_name: String = match sqlx::query_scalar(
        "SELECT name FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(n)) => n,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力存在確認失敗", e),
    };
    if faction_name != payload.expected_name {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_target_mismatch",
            "勢力名が一覧取得時から変更されているため削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }

    let member_uids = match collect_faction_member_uids_ex(&state.pool, faction_id).await {
        Ok(uids) => uids,
        Err(r) => return r,
    };
    let _save = state.begin_notification_save();
    let cleared_cells = match dissolve_and_sync(&state, season_id, fid_u16, &faction_name, Dissolution::Admin(&admin_session)).await {
        Ok(count) => count,
        Err(resp) => return resp,
    };
    tracing::warn!("管理者監査ログ: admin_id={} が勢力削除を実行 (faction_id={})", admin_id, faction_id);
    let del_msg = format!("所属勢力「{}」が管理者により削除されました", faction_name);
    state.enqueue_push_to_users(
        &member_uids,
        "勢力削除",
        del_msg.clone(),
        "faction",
        format!("admin-del-{}", faction_id),
    );
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(lifecycle_guard);
    drop(action_guard);

    state
        .persist_user_notifications_bulk_for_season_with_gen(
            season_id,
            Some(expected_map_gen),
            &member_uids,
            "faction",
            "勢力削除",
            &del_msg,
            None,
            None,
            None,
        )
        .await;

    Json(serde_json::json!({ "ok": true, "cleared_cells": cleared_cells })).into_response()
    })
    .await
}

#[allow(clippy::result_large_err)]
async fn delete_user_records_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    user_id: i64,
) -> Result<u64, Response> {
    crate::db::mark_action_notifications_read_in_tx(tx, season_id, "join_request", user_id, None)
        .await.map_err(|e| api_internal_err("参加申請通知の既読化失敗", e))?;
    if let Err(e) = sqlx::query("DELETE FROM faction_members WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー所属メンバー削除失敗", e));
    }
    if let Err(e) = sqlx::query("DELETE FROM faction_join_requests WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー参加申請削除失敗", e));
    }
    if let Err(e) = sqlx::query("DELETE FROM faction_create_cooldowns WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー勢力設立インターバル削除失敗", e));
    }
    if let Err(e) = sqlx::query("DELETE FROM faction_join_request_cooldowns WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー参加申請インターバル削除失敗", e));
    }
    if let Err(e) = sqlx::query("DELETE FROM push_subscriptions WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー Push 購読削除失敗", e));
    }
    if let Err(e) = sqlx::query("DELETE FROM user_notifications WHERE user_id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        return Err(api_internal_err("ユーザー通知削除失敗", e));
    }
    let res = match sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(user_id)
        .execute(&mut **tx)
        .await
    {
        Ok(r) => r,
        Err(e) => return Err(api_internal_err("ユーザー削除失敗", e)),
    };
    Ok(res.rows_affected())
}

/// 対象ユーザーの塗り手差分をインメモリ盤面へ反映する
pub(in crate::api) fn apply_user_painter_clear(
    state: &AppState,
    user_id: i64,
    user_painter_diffs: &[(u16, u16, u32)],
    user_painter_cids: &[usize],
) {
    if !user_painter_diffs.is_empty() {
        let mut board = state.board.write();
        board.apply_painter_diffs_in_place(user_painter_diffs, user_painter_cids);
        if let Ok(uid_u32) = u32::try_from(user_id) {
            board.remove_painted_user_id(uid_u32);
        }
    }
}

/// 削除・統合元ユーザーのインメモリ一時状態を掃除する
fn clear_deleted_user_runtime_state(state: &AppState, user_id: i64) {
    state.pending_last_disconnected.remove(&user_id);
    state.pending_client_meta.remove(&user_id);
    state.user_ap_sync_versions.remove(&user_id);
    state
        .auto_paint_deferred_user_ids
        .lock()
        .retain(|&id| id != user_id);
}

/// 削除ユーザー本人の再同期送信・セッション失効・関連ユーザー再同期をまとめて実行する
fn disconnect_deleted_user_and_resync(state: &AppState, user_id: i64, resync_targets: &[i64]) {
    // 削除対象本人のクライアントが即座に /api/auth/me (401) を検知できるよう、WS 解除前に再同期イベントを送る
    state.send_event_to_user(
        user_id,
        encode_event_json(METADATA_RESYNC_EVENT_JSON),
    );
    state.invalidate_deleted_user_sessions_by_uid(user_id);
    state.invalidate_online_users_cache();
    if !resync_targets.is_empty() {
        state.send_event_to_users(
            resync_targets,
            encode_event_json(METADATA_RESYNC_EVENT_JSON),
        );
    }
}

/// ユーザー削除の action_mutex 解放後に WS スロット回収を待つ
async fn finalize_deleted_user_after_action_guard(
    state: &AppState,
    user_id: i64,
) {
    state
        .wait_for_user_ws_slots_released(&[user_id], std::time::Duration::from_millis(100))
        .await;
}

#[derive(Deserialize, PartialEq, Eq, Debug, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedUserDeleteOutcome {
    UserOnly,
    TransferLeader,
    DissolveFaction,
}

#[derive(Deserialize)]
pub struct AdminDeleteUserPayload {
    pub entity_generation: String,
    pub expected_username: String,
    pub expected_faction_id: i64,
    pub expected_outcome: ExpectedUserDeleteOutcome,
}

pub async fn admin_delete_user(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(user_id): Path<i64>,
    payload: Option<Json<AdminDeleteUserPayload>>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();
    let Some(Json(payload)) = payload else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているためユーザー削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    };
    if payload.entity_generation.trim().is_empty() {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているためユーザー削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    run_uncancellable_mutation(async move {
    #[cfg(test)]
    state.record_admin_lock_wait();
    let action_guard = state.action_mutex.lock().await;
    let lifecycle_guard = state.season_lifecycle_lock.read().await;
    if let Err(resp) = verify_admin_write_session(&state, &admin_session).await {
        return resp;
    }
    let current_gen = match state.current_entity_generation().await {
        Ok(g) => g,
        Err(e) => return api_internal_err("エンティティ世代確認失敗", e),
    };
    if current_gen != payload.entity_generation {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_mismatch",
            "一覧の情報が古いためユーザー削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }
    let season_id = state.current_season_id();

    let Some((deleted_username, user_faction_id)) = (match sqlx::query_as::<_, (String, i64)>(
        "SELECT username, faction_id FROM users WHERE id = ?",
    )
    .bind(user_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("ユーザー存在確認失敗", e),
    }) else {
        return api_err(StatusCode::NOT_FOUND, "ユーザーが見つかりません");
    };
    if deleted_username != payload.expected_username {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_target_mismatch",
            "対象ユーザー情報が一覧取得時と一致しないため削除を中止しました。一覧を再取得して対象を再確認してください",
        );
    }

    // 現在シーズンで勢力主となっている勢力を優先して判定する（users.faction_id との万一の不整合も吸収）
    let leader_faction: Option<(i64, String)> = match sqlx::query_as(
        "SELECT id, name FROM factions WHERE leader_user_id = ? AND season_id = ?",
    )
    .bind(user_id)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt,
        Err(e) => return api_internal_err("ユーザーリーダー判定失敗", e),
    };

    let (is_leader, deleted_faction_id, deleted_faction_name) = if let Some((fid, fname)) =
        leader_faction
    {
        (true, fid, Some(fname))
    } else if user_faction_id > 0 {
        let fname_opt: Option<String> = match sqlx::query_scalar(
            "SELECT name FROM factions WHERE id = ? AND season_id = ?",
        )
        .bind(user_faction_id)
        .bind(season_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("削除ユーザー所属勢力名取得失敗", e),
        };
        if let Some(fname) = fname_opt {
            (false, user_faction_id, Some(fname))
        } else {
            (false, 0, None)
        }
    } else {
        (false, 0, None)
    };

    let fname = deleted_faction_name
        .unwrap_or_else(|| format!("勢力#{}", deleted_faction_id));

    let next_leader: Option<(i64, String)> = if is_leader {
        // 同一勢力に他メンバーがいれば副主優先・参加順で次期勢力主を選出する
        match sqlx::query_as(
            r#"
            SELECT fm.user_id, u.username
            FROM faction_members fm
            JOIN users u ON u.id = fm.user_id
            WHERE fm.faction_id = ? AND fm.user_id != ?
            ORDER BY fm.is_vice_leader DESC, fm.joined_at ASC, fm.user_id ASC
            LIMIT 1
            "#,
        )
        .bind(deleted_faction_id)
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("次期勢力主検索失敗", e),
        }
    } else {
        None
    };

    let actual_outcome = if !is_leader || deleted_faction_id <= 0 {
        ExpectedUserDeleteOutcome::UserOnly
    } else if next_leader.is_some() {
        ExpectedUserDeleteOutcome::TransferLeader
    } else {
        ExpectedUserDeleteOutcome::DissolveFaction
    };
    if actual_outcome == ExpectedUserDeleteOutcome::DissolveFaction
        && payload.expected_outcome != ExpectedUserDeleteOutcome::DissolveFaction
    {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "delete_outcome_dissolve_required",
            format!(
                "他メンバーの離脱や所属変更により勢力「{}」の解散が必要になったため削除を中止しました。一覧を再取得して解散を明示的に再確認してください",
                fname
            ),
        );
    }
    if deleted_faction_id != payload.expected_faction_id
        || actual_outcome != payload.expected_outcome
    {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "delete_outcome_mismatch",
            "対象ユーザーの所属または削除結果が一覧取得時から変更されたため削除を中止しました。一覧を再取得して再確認してください",
        );
    }

    if is_leader && next_leader.is_none() {
        // 最後の1人（ソロ勢力）のため勢力も同時に解散して盤面を無所属へ戻す
        let fid_u16 = match validate_faction_id_u16(deleted_faction_id) {
            Ok(id) => id,
            Err(r) => return r,
        };
        let cleared_cells = match dissolve_and_sync(
            &state, season_id, fid_u16, &fname, Dissolution::DeleteLeader(user_id, &deleted_username, &admin_session),
        ).await {
            Ok(count) => count,
            Err(resp) => return resp,
        };
        tracing::warn!(
            "管理者監査ログ: admin_id={} が勢力主削除に伴い勢力を自動解散 (user_id={}, faction_id={}, cleared_cells={})",
            admin_id, user_id, deleted_faction_id, cleared_cells
        );
        drop(lifecycle_guard);
        drop(action_guard);
        finalize_deleted_user_after_action_guard(&state, user_id)
            .await;
        return Json(serde_json::json!({
            "ok": true,
            "dissolved_faction_id": deleted_faction_id,
            "dissolved_faction_name": fname,
            "cleared_cells": cleared_cells,
        }))
        .into_response();
    }

    let faction_member_uids = if deleted_faction_id > 0 {
        match collect_faction_member_uids_except_ex(&state.pool, deleted_faction_id, user_id).await {
            Ok(uids) => uids,
            Err(r) => return r,
        }
    } else {
        Vec::new()
    };
    let affected_users =
        match collect_join_request_managers_ex(&state.pool, user_id, season_id, None).await {
            Ok(uids) => uids,
            Err(r) => return r,
        };
    let (user_painter_diffs, user_painter_payloads, user_painter_cids) =
        match collect_clear_user_painter_payloads(&state, user_id).await {
            Ok(res) => res,
            Err(resp) => return resp,
        };

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("ユーザー削除TX開始失敗", e),
    };
    if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
        return resp;
    }
    if let Some((new_leader_uid, _)) = &next_leader {
        if let Err(e) = sqlx::query("UPDATE factions SET leader_user_id = ? WHERE id = ?")
            .bind(new_leader_uid)
            .bind(deleted_faction_id)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("次期勢力主更新失敗", e);
        }
        if let Err(e) = sqlx::query(
            "UPDATE faction_members SET is_vice_leader = 0 WHERE faction_id = ? AND user_id = ?",
        )
        .bind(deleted_faction_id)
        .bind(new_leader_uid)
        .execute(&mut *tx)
        .await
        {
            return api_internal_err("新勢力主権限更新失敗", e);
        }
    }
    match delete_user_records_in_tx(&mut tx, season_id, user_id).await {
        Ok(0) => return api_err(StatusCode::NOT_FOUND, "ユーザーが見つかりません"),
        Ok(_) => {}
        Err(r) => return r,
    }

    let delete_log_summary = if deleted_faction_id > 0 {
        format!("ユーザー「{}」削除（所属:「{}」）", deleted_username, fname)
    } else {
        format!("ユーザー「{}」削除", deleted_username)
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, 0, "管理者", deleted_faction_id, "system", &delete_log_summary),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if let Some((new_leader_uid, new_leader_username)) = &next_leader {
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, *new_leader_uid, new_leader_username, deleted_faction_id, "faction", &format!("「{}」新リーダー就任", fname)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
    }

    if let Err(e) =
        crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &user_painter_payloads).await
    {
        return api_internal_err("ユーザー削除塗りプレイヤー記録クリア失敗", e);
    }

    if let Err(e) = tx.commit().await {
        return api_internal_err("ユーザー削除TXコミット失敗", e);
    }
    apply_user_painter_clear(&state, user_id, &user_painter_diffs, &user_painter_cids);
    clear_deleted_user_runtime_state(&state, user_id);
    if let Some((new_leader_uid, _)) = &next_leader {
        tracing::warn!(
            "管理者監査ログ: admin_id={} が勢力主ユーザー削除・自動引き継ぎを実行 (user_id={}, faction_id={}, new_leader_user_id={})",
            admin_id,
            user_id,
            deleted_faction_id,
            new_leader_uid
        );
    } else {
        tracing::warn!(
            "管理者監査ログ: admin_id={} がユーザー削除を実行 (user_id={})",
            admin_id,
            user_id
        );
    }

    let save = (!faction_member_uids.is_empty()).then(|| state.begin_notification_save());
    let mut notifications = Vec::new();
    disconnect_deleted_user_and_resync(&state, user_id, &affected_users);
    if deleted_faction_id > 0 {
        state.invalidate_factions_cache();
        if !faction_member_uids.is_empty() {
            let leave_ev = serde_json::json!({
                "type": "faction_member_left",
                "faction_id": deleted_faction_id,
                "faction_name": fname,
                "user_id": user_id,
                "username": deleted_username,
            });
            state.send_event_to_users(
                &faction_member_uids,
                encode_event_json(&leave_ev.to_string()),
            );
            notifications.extend(AppState::build_bulk_user_notifications(
                &faction_member_uids,
                "faction",
                "メンバー脱退",
                &format!("{} が勢力「{}」から脱退しました", deleted_username, fname),
                None,
                None,
                None,
            ));
        }
        if let Some((new_leader_uid, ref new_leader_username)) = next_leader {
            let transfer_ev = serde_json::json!({
                "type": "faction_leader_transferred",
                "faction_id": deleted_faction_id,
                "faction_name": fname,
                "new_leader_user_id": new_leader_uid,
                "new_leader_username": new_leader_username,
            });
            state.send_event_to_users(
                &faction_member_uids,
                encode_event_json(&transfer_ev.to_string()),
            );
            let leader_msg = format!("あなたが勢力「{}」の新しい勢力主になりました", fname);
            state.enqueue_push_to_users(
                &[new_leader_uid],
                "勢力主就任",
                leader_msg.clone(),
                "faction",
                format!("leader-{}", deleted_faction_id),
            );
            notifications.extend(AppState::build_bulk_user_notifications(
                &[new_leader_uid],
                "faction",
                "勢力主就任",
                &leader_msg,
                None,
                None,
                None,
            ));
            let other_uids: Vec<i64> = faction_member_uids
                .into_iter()
                .filter(|&id| id != new_leader_uid)
                .collect();
            if !other_uids.is_empty() {
                notifications.extend(AppState::build_bulk_user_notifications(
                    &other_uids,
                    "faction",
                    "勢力主交代",
                    &format!("{} が勢力「{}」の新しい勢力主になりました", new_leader_username, fname),
                    None,
                    None,
                    None,
                ));
            }
        }
        let painters_cleared = !user_painter_diffs.is_empty();
        let ev = serde_json::json!({
            "type": "faction_updated",
            "faction_id": deleted_faction_id,
            "painters_cleared": painters_cleared,
        });
        state.broadcast_event_frame(encode_event_json(&ev.to_string()));
    } else {
        if !user_painter_diffs.is_empty() {
            state.invalidate_factions_cache();
            let ev = serde_json::json!({
                "type": "faction_updated",
                "faction_id": 0,
                "painters_cleared": true,
            });
            state.broadcast_event_frame(encode_event_json(&ev.to_string()));
        }
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    }
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(lifecycle_guard);
    drop(action_guard);
    if !notifications.is_empty() {
        state.persist_user_notifications_for_season_with_gen(
            season_id, Some(expected_map_gen), &notifications,
        ).await;
    }
    drop(save);
    finalize_deleted_user_after_action_guard(&state, user_id).await;
    if let Some((uid, username)) = next_leader {
        return Json(serde_json::json!({
            "ok": true,
            "new_leader_user_id": uid,
            "new_leader_username": username,
        })).into_response();
    }
    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct AdminMergeUserPayload {
    pub target_user_id: i64,
    pub source_user_id: i64,
    #[serde(default)]
    pub entity_generation: String,
    #[serde(default)]
    pub expected_target_username: String,
    #[serde(default)]
    pub expected_source_username: String,
}

/// 指定ユーザーが現シーズンで勢力主または勢力メンバーとして所属中かを3観点で判定する
async fn is_user_affiliated_in_season<'e, E: sqlx::SqliteExecutor<'e>>(
    executor: E,
    user_id: i64,
    season_id: i64,
) -> Result<bool, sqlx::Error> {
    let affiliated: i64 = sqlx::query_scalar(
        r#"
        SELECT
            EXISTS(SELECT 1 FROM factions WHERE leader_user_id = ? AND season_id = ?)
            OR EXISTS(
                SELECT 1
                FROM faction_members fm
                JOIN factions f ON f.id = fm.faction_id
                WHERE fm.user_id = ? AND f.season_id = ?
            )
            OR EXISTS(
                SELECT 1
                FROM users u
                JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
                WHERE u.id = ? AND u.faction_id > 0
            )
        "#,
    )
    .bind(user_id)
    .bind(season_id)
    .bind(user_id)
    .bind(season_id)
    .bind(season_id)
    .bind(user_id)
    .fetch_one(executor)
    .await?;
    Ok(affiliated != 0)
}

/// 作り直した無所属アカウントのパスワードハッシュを元のアカウントへ引き継ぎ統合する
pub async fn admin_merge_user(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AdminMergeUserPayload>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_rate_limit(&state, &ip) {
        return r;
    }
    let admin_session = match resolve_admin_session(&state, &headers).await {
        Ok(s) => s,
        Err(response) => return response,
    };
    let admin_id = admin_session.admin_id.clone();
    if payload.target_user_id <= 0 || payload.source_user_id <= 0 {
        return api_err(StatusCode::BAD_REQUEST, "無効なユーザーIDです");
    }
    if payload.target_user_id == payload.source_user_id {
        return api_err(
            StatusCode::BAD_REQUEST,
            "同一アカウント同士は引き継ぎできません",
        );
    }

    if payload.entity_generation.trim().is_empty() {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "entity_generation_required",
            "一覧の世代情報が不足しているためアカウント引き継ぎを中止しました。一覧を再取得して対象を再確認してください",
        );
    }

    let target_user_id = payload.target_user_id;
    let source_user_id = payload.source_user_id;
    let expected_generation = payload.entity_generation;
    let expected_target_username = payload.expected_target_username;
    let expected_source_username = payload.expected_source_username;

    run_uncancellable_mutation(async move {
        // schedule.rs 等のロック順序（action_mutex -> season_lifecycle_lock -> begin_immediate）を遵守する
        let action_guard = state.action_mutex.lock().await;
        let _lifecycle_guard = state.season_lifecycle_lock.read().await;
        let current_gen = match state.current_entity_generation().await {
            Ok(g) => g,
            Err(e) => return api_internal_err("エンティティ世代確認失敗", e),
        };
        if current_gen != expected_generation {
            return api_err_with_code(
                StatusCode::CONFLICT,
                "entity_generation_mismatch",
                "一覧の情報が古いためアカウント引き継ぎを中止しました。一覧を再取得して対象を再確認してください",
            );
        }
        let season_id = state.current_season_id();

        let target_username: Option<String> =
            match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
                .bind(target_user_id)
                .fetch_optional(&state.pool)
                .await
            {
                Ok(v) => v,
                Err(e) => return api_internal_err("引き継ぎ先ユーザー確認失敗", e),
            };
        let Some(target_username) = target_username else {
            return api_err(StatusCode::NOT_FOUND, "引き継ぎ先のアカウントが見つかりません");
        };
        if target_username != expected_target_username {
            return api_err_with_code(
                StatusCode::CONFLICT,
                "entity_target_mismatch",
                "引き継ぎ先アカウント情報が一覧取得時と一致しないため中止しました。一覧を再取得して対象を再確認してください",
            );
        }

        let source_username: Option<String> =
            match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
                .bind(source_user_id)
                .fetch_optional(&state.pool)
                .await
            {
                Ok(v) => v,
                Err(e) => return api_internal_err("引き継ぎ元ユーザー確認失敗", e),
            };
        let Some(source_username) = source_username else {
            return api_err(StatusCode::NOT_FOUND, "引き継ぎ元のアカウントが見つかりません");
        };
        if source_username != expected_source_username {
            return api_err_with_code(
                StatusCode::CONFLICT,
                "entity_target_mismatch",
                "引き継ぎ元アカウント情報が一覧取得時と一致しないため中止しました。一覧を再取得して対象を再確認してください",
            );
        }

        match is_user_affiliated_in_season(&state.pool, source_user_id, season_id).await {
            Ok(true) => {
                return api_err(
                    StatusCode::CONFLICT,
                    "引き継ぎ元のアカウントは勢力に所属しているためマージできません。無所属のアカウントのみ指定できます",
                );
            }
            Ok(false) => {}
            Err(e) => return api_internal_err("引き継ぎ元所属確認失敗", e),
        }

        let affected_users =
            match collect_join_request_managers_ex(&state.pool, source_user_id, season_id, None)
                .await
            {
                Ok(uids) => uids,
                Err(r) => return r,
            };
        let (user_painter_diffs, user_painter_payloads, user_painter_cids) =
            match collect_clear_user_painter_payloads(&state, source_user_id).await {
                Ok(res) => res,
                Err(resp) => return resp,
            };

        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => return api_internal_err("アカウント引き継ぎTX開始失敗", e),
        };
        if let Err(resp) = verify_admin_write_session_in_tx(&mut tx, &state, &admin_session).await {
            return resp;
        }

        let Some((target_username, target_raw_faction_id)) = (match sqlx::query_as::<_, (String, i64)>(
            "SELECT username, faction_id FROM users WHERE id = ?",
        )
        .bind(target_user_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("引き継ぎ先ユーザー再確認失敗", e),
        }) else {
            return api_err(StatusCode::NOT_FOUND, "引き継ぎ先のアカウントが見つかりません");
        };

        let Some((source_username, source_password_hash)) = (match sqlx::query_as::<_, (String, String)>(
            "SELECT username, password_hash FROM users WHERE id = ?",
        )
        .bind(source_user_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opt) => opt,
            Err(e) => return api_internal_err("引き継ぎ元ユーザー再確認失敗", e),
        }) else {
            return api_err(StatusCode::NOT_FOUND, "引き継ぎ元のアカウントが見つかりません");
        };

        match is_user_affiliated_in_season(&mut *tx, source_user_id, season_id).await {
            Ok(true) => {
                return api_err(
                    StatusCode::CONFLICT,
                    "引き継ぎ元のアカウントは勢力に所属しているためマージできません。無所属のアカウントのみ指定できます",
                );
            }
            Ok(false) => {}
            Err(e) => return api_internal_err("引き継ぎ元所属再確認失敗", e),
        }

        let target_effective_faction_id = if target_raw_faction_id > 0 {
            match sqlx::query_scalar::<_, i64>(
                "SELECT 1 FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(target_raw_faction_id)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
            {
                Ok(Some(_)) => target_raw_faction_id,
                Ok(None) => 0,
                Err(e) => return api_internal_err("引き継ぎ先勢力確認失敗", e),
            }
        } else {
            0
        };

        if let Err(e) = sqlx::query("UPDATE users SET password_hash = ? WHERE id = ?")
            .bind(&source_password_hash)
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("パスワードハッシュ引き継ぎ失敗", e);
        }

        if let Err(e) = sqlx::query("DELETE FROM sessions WHERE user_id IN (?, ?)")
            .bind(target_user_id)
            .bind(source_user_id)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("既存セッション失効失敗", e);
        }

        // 旧端末や第三者端末へ通知が残らないよう、引き継ぎ先アカウントの Push 購読も解除する
        if let Err(e) = sqlx::query("DELETE FROM push_subscriptions WHERE user_id = ?")
            .bind(target_user_id)
            .execute(&mut *tx)
            .await
        {
            return api_internal_err("引き継ぎ先 Push 購読削除失敗", e);
        }

        match delete_user_records_in_tx(&mut tx, season_id, source_user_id).await {
            Ok(0) => {
                return api_err(StatusCode::NOT_FOUND, "引き継ぎ元のアカウントが見つかりません");
            }
            Ok(_) => {}
            Err(r) => return r,
        }

        if !user_painter_payloads.is_empty() {
            if let Err(e) =
                crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &user_painter_payloads)
                    .await
            {
                return api_internal_err("引き継ぎ元塗りプレイヤー記録クリア失敗", e);
            }
        }

        let merge_log_summary = format!(
            "アカウント統合：「{}」({}) → 「{}」({})",
            source_username, source_user_id, target_username, target_user_id
        );
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(
                season_id,
                target_user_id,
                "管理者",
                target_effective_faction_id,
                "system",
                &merge_log_summary,
            )
            .with_visibility(LOG_VISIBILITY_ADMIN_ONLY),
        )
        .await
        {
            return api_internal_err("アカウント引き継ぎ監査ログ記録失敗", e);
        }

        if let Err(e) = tx.commit().await {
            return api_internal_err("アカウント引き継ぎTXコミット失敗", e);
        }

        let painters_cleared = !user_painter_diffs.is_empty();
        apply_user_painter_clear(
            &state,
            source_user_id,
            &user_painter_diffs,
            &user_painter_cids,
        );
        clear_deleted_user_runtime_state(&state, source_user_id);

        tracing::warn!(
            "管理者監査ログ: admin_id={} がアカウント引き継ぎを実行 (target_user_id={}, target_username={}, source_user_id={}, source_username={})",
            admin_id,
            target_user_id,
            target_username,
            source_user_id,
            source_username
        );

        // 両アカウントの既存クライアントが即座に認証失効を検知できるよう、WS 解除前に再同期イベントを送る
        state.send_event_to_user(
            source_user_id,
            encode_event_json(METADATA_RESYNC_EVENT_JSON),
        );
        state.send_event_to_user(
            target_user_id,
            encode_event_json(METADATA_RESYNC_EVENT_JSON),
        );
        state.invalidate_deleted_user_sessions_by_uid(source_user_id);
        state.invalidate_user_sessions_by_uid(target_user_id);
        // パスワード忘れ時のログイン失敗で消費された引き継ぎ先アカウント別の試行制限をリセットする
        let target_username_key = target_username.trim().to_lowercase();
        if !target_username_key.is_empty() {
            state.login_username_limiter.remove_key(&target_username_key);
            state
                .login_account_limiter
                .remove_keys_with_delimited_value('|', &target_username_key);
        }
        state.invalidate_online_users_cache();

        if painters_cleared {
            state.invalidate_factions_cache();
            let ev = serde_json::json!({
                "type": "faction_updated",
                "faction_id": 0,
                "painters_cleared": true,
            });
            state.broadcast_event_frame(encode_event_json(&ev.to_string()));
        }
        if !affected_users.is_empty() {
            state.send_event_to_users(
                &affected_users,
                encode_event_json(METADATA_RESYNC_EVENT_JSON),
            );
        }
        drop(_lifecycle_guard);
        drop(action_guard);
        state
            .wait_for_user_ws_slots_released(
                &[source_user_id, target_user_id],
                std::time::Duration::from_millis(100),
            )
            .await;

        Json(serde_json::json!({
            "ok": true,
            "target_user_id": target_user_id,
            "target_username": target_username,
            "source_user_id": source_user_id,
            "source_username": source_username,
        }))
        .into_response()
    })
    .await
}

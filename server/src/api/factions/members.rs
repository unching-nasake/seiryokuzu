use super::*;

fn verify_removal_names(headers: &HeaderMap, username: &str, faction: &str) -> Result<(), Response> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if let Some(names) = headers.get("x-confirmed-names") {
        let expected = format!("{}.{}", STANDARD.encode(username), STANDARD.encode(faction));
        if names.as_bytes() != expected.as_bytes() {
            return Err(api_err(StatusCode::CONFLICT, "対象者または勢力名が変わりました。再確認してください"));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct CreateFactionPayload {
    pub name: String,
    pub color_id: i64,
    #[serde(default)]
    pub x: Option<i64>,
    #[serde(default)]
    pub y: Option<i64>,
    #[serde(default)]
    pub expected_ap_cost: Option<i64>,
}

pub async fn create_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CreateFactionPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };

    let max_len = state.current_faction_name_max_len();
    let name = match validate_display_name(&payload.name, 1, max_len, "勢力名") {
        Ok(n) => n,
        Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
    };
    if !(0..crate::palette::PALETTE_SIZE as i64).contains(&payload.color_id) {
        return api_err(StatusCode::BAD_REQUEST, "勢力カラーIDは 0..255 で指定してください");
    }
    let (Some(raw_x), Some(raw_y)) = (payload.x, payload.y) else {
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力を設立するには盤面上の空き地を選択してください",
        );
    };
    let (Ok(x_u16), Ok(y_u16)) = (u16::try_from(raw_x), u16::try_from(raw_y)) else {
        return api_err(StatusCode::BAD_REQUEST, "指定された座標が盤面範囲外です");
    };
    let ux = x_u16 as usize;
    let uy = y_u16 as usize;
    let color_id_u8 = payload.color_id as u8;

    crate::api::run_uncancellable_mutation(async move {
    let _action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力を設立") {
        return r;
    }

    // 設立地点が盤面内の空き地（陸地・無所属）であることを検証
    {
        let board = state.board.read();
        if ux >= board.width || uy >= board.height {
            return api_err(StatusCode::BAD_REQUEST, "指定された座標が盤面範囲外です");
        }
        let cell = board.cells[board.idx(ux, uy)];
        if !cell.is_land() {
            return api_err(
                StatusCode::BAD_REQUEST,
                "海マスには勢力を設立できません。空き地（陸地）を選択してください",
            );
        }
        if cell.faction_id != 0 {
            return api_err(
                StatusCode::CONFLICT,
                "すでに他勢力が占領しているマスには勢力を設立できません。空き地を選択してください",
            );
        }
        if cell.old_core_faction != 0 && cell.old_core_ttl() > 0 {
            return api_err(
                StatusCode::CONFLICT,
                "他勢力の旧中核履歴が残っているマスには勢力を設立できません。別の空き地を選択してください",
            );
        }
    }

    let cost_cfg = state.current_cost_config();
    let rules_cfg = state.current_game_rules();
    // 設立時の最初の1マス目は飛び地判定せず通常の塗り基本コストで塗る
    let claim_cost = cost_cfg.claim_cost;
    let claim_cost_i64 = claim_cost as i64;
    let will_consume_initial_core = rules_cfg.initial_core_quota > 0;
    let initial_core_flag = i64::from(will_consume_initial_core);
    let protection_ticks = rules_cfg.faction_protection_ticks as i64;
    let eval = crate::board::EvaluatedAction {
        support_owner: None,
        kind: crate::board::ActionKind::ClaimNeutral,
        cost: claim_cost,
        is_enclave: false,
        target_faction: 0,
        custom_color: None,
    };

    let season_id = state.current_season_id();
    let now = crate::db::now_rfc3339();

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力設立TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力を設立") {
        return r;
    }

    // トランザクション内で既存勢力に所属していないか・APが足りているか確認（同時設立 TOCTOU 防止・フェイルオープン解消）
    let (cur_fid, current_ap, founder_name): (i64, i64, String) =
        match sqlx::query("SELECT faction_id, ap, username FROM users WHERE id = ?")
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(Some(r)) => (r.get("faction_id"), r.get("ap"), r.get("username")),
            Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
            Err(e) => return api_internal_err("ユーザー所属確認失敗", e),
        };

    let actual_fid = if cur_fid > 0 {
        let exists = match sqlx::query("SELECT 1 FROM factions WHERE id = ? AND season_id = ?")
            .bind(cur_fid)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
        {
            Ok(opt) => opt.is_some(),
            Err(e) => return api_internal_err("既存勢力確認失敗", e),
        };
        if exists { cur_fid } else { 0 }
    } else {
        0
    };
    if let Err(response) = verify_expected_session_and_faction(&headers, actual_fid) {
        return response;
    }
    if actual_fid > 0 {
        return api_err(
            StatusCode::CONFLICT,
            "既に別の勢力に所属しています。先に脱退してください",
        );
    }

    let create_cooldown_remain =
        match get_faction_create_cooldown_ticks_ex(&mut *tx, season_id, uid).await {
            Ok(rem) => rem,
            Err(r) => return r,
        };
    if create_cooldown_remain > 0 {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "勢力設立のインターバル中のため、あと{} Tick お待ちください",
                create_cooldown_remain
            ),
        );
    }

    if let Some(expected_cost) = payload.expected_ap_cost {
        if expected_cost != claim_cost_i64 {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!(
                        "勢力設立の消費APが変更されました（表示: {} AP → 現在: {} AP）。最新額で再確認してください",
                        expected_cost, claim_cost_i64
                    ),
                    "code": "create_cost_changed",
                    "expected_ap_cost": expected_cost,
                    "current_ap_cost": claim_cost_i64,
                })),
            )
                .into_response();
        }
    }

    if current_ap < claim_cost_i64 {
        return api_err(
            StatusCode::BAD_REQUEST,
            format!(
                "APが不足しています（必要: {} AP / 保有: {} AP）",
                claim_cost, current_ap
            ),
        );
    }

    let res = sqlx::query(
        r#"
        INSERT INTO factions (
            season_id, name, color_id, leader_user_id,
            initial_core_used, territory_count, core_count, ever_had_territory, allow_member_recolor, protection_remaining_ticks, created_at
        )
        VALUES (?, ?, ?, ?, ?, 1, ?, 1, 1, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(&name)
    .bind(payload.color_id)
    .bind(uid)
    .bind(initial_core_flag)
    .bind(initial_core_flag)
    .bind(protection_ticks)
    .bind(&now)
    .execute(&mut *tx)
    .await;

    let fid = match res {
        Ok(r) => r.last_insert_rowid(),
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                return api_err(
                    StatusCode::CONFLICT,
                    "勢力名または勢力カラーが他の勢力と重複しています",
                );
            }
            return api_internal_err("勢力作成失敗", e);
        }
    };

    let Ok(fid_u16) = u16::try_from(fid) else {
        let _ = tx.rollback().await;
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力IDの上限に達したため新規作成できません",
        );
    };
    if fid_u16 == 0 || fid_u16 > crate::board::MAX_FACTION_ID {
        let _ = tx.rollback().await;
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力IDの上限に達したため新規作成できません",
        );
    }

    if let Err(e) =
        crate::db::upsert_faction_history_tx(&mut tx, season_id, fid, &name, payload.color_id).await
    {
        return api_internal_err("勢力履歴登録失敗", e);
    }

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO faction_members
        (faction_id, user_id, is_vice_leader, joined_at)
        VALUES (?, ?, 0, ?)
        "#,
    )
    .bind(fid)
    .bind(uid)
    .bind(&now)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("勢力メンバー登録失敗", e);
    }

    let ap_upd = match sqlx::query(
        "UPDATE users SET faction_id = ?, ap = ap - ?, auto_paint_strategy_faction_id = CASE WHEN auto_paint_strategy_faction_id = ? THEN 0 ELSE auto_paint_strategy_faction_id END WHERE id = ? AND ap >= ?",
    )
    .bind(fid)
    .bind(claim_cost_i64)
    .bind(fid)
    .bind(uid)
    .bind(claim_cost_i64)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("ユーザー勢力・AP更新失敗", e),
    };
    if ap_upd.rows_affected() != 1 {
        let _ = tx.rollback().await;
        return api_err(StatusCode::BAD_REQUEST, "APが不足しています");
    }
    let new_ap = current_ap - claim_cost_i64;

    // 勢力設立前に他勢力へ出していた未処理の参加申請を論理失効させ、対象勢力の主・副主へ通知する
    let invalidated_notices = match invalidate_pending_join_requests_on_join_tx(
        &mut tx,
        uid,
        &founder_name,
        fid,
        &name,
        season_id,
    )
    .await
    {
        Ok(n) => n,
        Err(r) => return r,
    };

    if let Err(resp) = set_faction_create_cooldown_tx(
        &mut tx,
        season_id,
        uid,
        rules_cfg.faction_create_cooldown_ticks,
    )
    .await
    {
        return resp;
    }

    let create_log_desc = if protection_ticks > 0 {
        format!(
            "({},{}) 「{}」設立 (-{} AP / 保護{}T)",
            x_u16, y_u16, name, claim_cost, protection_ticks
        )
    } else {
        format!(
            "({},{}) 「{}」設立 (-{} AP)",
            x_u16, y_u16, name, claim_cost
        )
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &founder_name, fid, "faction", &create_log_desc),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    let tl_created_payload = serde_json::json!({
        "faction_id": fid,
        "name": name,
        "x": x_u16,
        "y": y_u16,
    });
    if let Err(e) = crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
        &mut *tx,
        season_id,
        i64::from(state.current_tick_number()),
        "faction_created",
        Some(fid),
        None,
        &tl_created_payload,
        &now,
    )
    .await
    {
        return api_internal_err("タイムラプス建国イベント記録失敗", e);
    }

    // 最初の1マス目のチャンク変更を同一トランザクションで保存する
    let uid_u32 = u32::try_from(uid).unwrap_or(0);
    let (chunk_id, chunk_blob, painter_blob, dev_blob) = {
        let board = state.board.read();
        let (next_cell, _) = board.compute_evaluated_action_with_rules(
            ux,
            uy,
            fid_u16,
            color_id_u8,
            color_id_u8,
            eval,
            will_consume_initial_core,
            &rules_cfg,
        );
        let cid = board.chunk_id(ux, uy);
        let blob = board.extract_chunk_bytes_with_override(cid, ux, uy, next_cell);
        let p_blob = if uid_u32 != 0 {
            Some(board.extract_painter_chunk_bytes_with_override(cid, ux, uy, uid_u32))
        } else {
            None
        };
        let d_blob = board.extract_development_chunk_bytes_with_override(
            cid,
            ux,
            uy,
            crate::board::MIN_OWNED_DEVELOPMENT,
        );
        (cid, blob, p_blob, d_blob)
    };
    if let Err(e) = crate::db::save_chunks_in_tx(&mut tx, season_id, &[(chunk_id, chunk_blob)]).await {
        return api_internal_err("勢力設立チャンクDB保存失敗", e);
    }
    if let Some(p_blob) = painter_blob {
        if let Err(e) =
            crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &[(chunk_id, p_blob)]).await
        {
            return api_internal_err("勢力設立塗りプレイヤーチャンクDB保存失敗", e);
        }
    }
    if let Err(e) =
        crate::db::save_development_chunks_in_tx(&mut tx, season_id, &[(chunk_id, dev_blob)]).await
    {
        return api_internal_err("勢力設立開発度チャンクDB保存失敗", e);
    }

    if let Err(e) = state.commit_painted_chunks(tx, season_id, state.map_generation.load(Ordering::Acquire), &[chunk_id]).await {
        return api_internal_err("勢力設立TXコミット失敗", e);
    }

    // コミット成功後にインメモリ盤面へ反映し、差分と設立イベントを配信する
    let ((applied_cell, _), board_ver, dev_ver) = {
        let mut board = state.board.write();
        let res = board.apply_evaluated_action_with_rules(
            ux,
            uy,
            fid_u16,
            color_id_u8,
            color_id_u8,
            eval,
            will_consume_initial_core,
            &rules_cfg,
        );
        if uid_u32 != 0 {
            board.set_painter_in_place(ux, uy, uid_u32);
            board.clear_painter_chunk_dirty_ids(&[chunk_id]);
        }
        board.set_development_in_place(ux, uy, crate::board::MIN_OWNED_DEVELOPMENT);
        board.clear_development_chunk_dirty_ids(&[chunk_id]);
        board.clear_chunk_dirty_ids(&[chunk_id]);
        let (start_ver, _) = state.bump_board_version_n(1);
        let dev_ver = state.bump_dev_version();
        (res, start_ver, dev_ver)
    };
    state.bump_encirclement_port_seas_version();
    state.clear_dev_snapshot_cache();
    state.invalidate_factions_cache();

    state.broadcast_diff_frame(encode_cell_diff_batch(
        board_ver,
        &[(x_u16, y_u16, applied_cell)],
    ));
    state.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(
        dev_ver,
        &[(x_u16, y_u16, crate::board::MIN_OWNED_DEVELOPMENT)],
    ));

    // 塗り・分離独立と同じ確定順で、設立者の全接続へ AP 同期版を通知する
    let ap_version = state.next_user_ap_version(uid);
    let ap_event = serde_json::json!({
        "type": "ap_synced",
        "ap": new_ap,
        "ap_version": ap_version,
    });
    state.send_event_to_user(uid, encode_event_json(&ap_event.to_string()));

    let _save = (!invalidated_notices.is_empty()).then(|| state.begin_notification_save());
    dispatch_invalidated_join_requests_ws(&state, uid, &founder_name, &name, &invalidated_notices);

    let event = serde_json::json!({
        "type": "faction_created",
        "faction_id": fid,
        "name": name,
        "color_id": payload.color_id,
        "leader_user_id": uid,
        "protection_remaining_ticks": protection_ticks,
        "x": x_u16,
        "y": y_u16,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(_action_guard);

    dispatch_invalidated_join_requests_db(
        &state,
        season_id,
        Some(expected_map_gen),
        &founder_name,
        &name,
        &invalidated_notices,
    )
    .await;

    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "id": fid,
            "name": name,
            "color_id": payload.color_id,
            "x": x_u16,
            "y": y_u16,
            "ap": new_ap,
            "cost": claim_cost,
            "is_core": applied_cell.is_core(),
            "protection_remaining_ticks": protection_ticks,
        })),
    )
        .into_response()
    })
    .await
}

#[derive(Serialize)]
pub struct FactionMemberInfo {
    pub user_id: i64,
    pub username: String,
    pub is_leader: bool,
    pub is_vice_leader: bool,
    pub joined_gen: i64,
}

pub async fn get_faction_detail(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    get_faction_detail_with_hook(state, headers, faction_id, |_| async {}).await
}

pub(crate) async fn get_faction_detail_with_hook<F, Fut>(
    state: Arc<AppState>,
    headers: HeaderMap,
    faction_id: i64,
    mut after_db_read: F,
) -> Response
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    const MAX_CONSISTENT_ATTEMPTS: usize = 3;
    // 勢力メンバー・内部権限・方針を含むため、ログイン済みかつ対象勢力に所属する本人限定とする
    let _lifecycle = state.season_lifecycle_lock.read().await;
    for attempt in 0..MAX_CONSISTENT_ATTEMPTS {
        let version = FactionReadVersion::capture(&state);
        let season_id = version.season_id;
        let (uid, mut tx) = match faction_read_session(&state, &headers).await {
            Ok(session) => session,
            Err(response) => return response,
        };
        let user_faction_id: i64 =
            match sqlx::query_scalar("SELECT faction_id FROM users WHERE id = ?")
                .bind(uid)
                .fetch_optional(&mut *tx)
                .await
            {
                Ok(Some(fid)) => fid,
                Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ログインが必要です"),
                Err(e) => return api_internal_err("ユーザー所属勢力確認失敗", e),
            };
        if user_faction_id <= 0 || user_faction_id != faction_id {
            return api_err(
                StatusCode::FORBIDDEN,
                "所属していない勢力の詳細情報は閲覧できません",
            );
        }

        let frow = match sqlx::query(
            r#"
            SELECT id, name, color_id, leader_user_id, initial_core_used, territory_count, core_count,
                   allow_auto_paint, allow_member_declare_war, allow_member_recolor, join_policy,
                   protection_remaining_ticks, points, ap_grant_cooldown_ticks
            FROM factions WHERE id = ? AND season_id = ?
            "#,
        )
        .bind(faction_id)
        .bind(season_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(Some(r)) => r,
            Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
            Err(e) => return api_internal_err("勢力詳細取得失敗", e),
        };

        let leader_id: i64 = frow.get("leader_user_id");
        let mrows = match sqlx::query(
            r#"
            SELECT fm.user_id, u.username, fm.is_vice_leader, fm.joined_gen
            FROM faction_members fm
            JOIN users u ON u.id = fm.user_id
            WHERE fm.faction_id = ?
            ORDER BY (fm.user_id = ?) DESC, fm.is_vice_leader DESC, fm.joined_at ASC
            "#,
        )
        .bind(faction_id)
        .bind(leader_id)
        .fetch_all(&mut *tx)
        .await
        {
            Ok(rows) => rows,
            Err(e) => return api_internal_err("勢力メンバー一覧取得失敗", e),
        };

        if let Err(e) = tx.commit().await {
            return api_internal_err("読み取り終了失敗", e);
        }

        after_db_read(attempt).await;

        let members: Vec<FactionMemberInfo> = mrows
            .into_iter()
            .map(|r| {
                let uid: i64 = r.get("user_id");
                FactionMemberInfo {
                    user_id: uid,
                    username: r.get("username"),
                    is_leader: uid == leader_id,
                    is_vice_leader: uid != leader_id && r.get::<i64, _>("is_vice_leader") != 0,
                    joined_gen: r.get("joined_gen"),
                }
            })
            .collect();

        let pts: i64 = frow.get("points");
        let rules_cfg = state.current_game_rules();
        let cost_cfg = state.current_cost_config();
        let settlement_elapsed = state.point_settlement_elapsed_ticks.load(Ordering::Acquire);
        let next_settlement_in = rules_cfg
            .point_settlement_interval_ticks
            .saturating_sub(settlement_elapsed)
            .max(1);
        let (wars, protectorates) =
            match crate::api::public::load_active_economy_diplomacy(&state.pool, season_id).await {
                Ok(v) => v,
                Err(e) => return api_internal_err("勢力収支計算用の外交情報取得失敗", e),
            };
        let econ = if let Ok(fid_u16) = u16::try_from(faction_id) {
            let board_arc = Arc::clone(&state.board);
            let rules_bg = rules_cfg;
            let cost_bg = cost_cfg;
            match tokio::task::spawn_blocking(move || {
                let board = board_arc.read();
                crate::board::compute_faction_economy_with_upkeep_details(
                    &board,
                    fid_u16,
                    &wars,
                    &protectorates,
                    &cost_bg,
                    &rules_bg,
                    None,
                )
                .by_faction
                .get(&fid_u16)
                .copied()
                .unwrap_or_default()
            })
            .await
            {
                Ok(v) => v,
                Err(e) => return api_internal_err("勢力収支計算タスク失敗", e),
            }
        } else {
            crate::board::FactionEconomySnapshot::default()
        };

        // DB・決算カウント・外交・盤面収支の取得開始から応答確定まで同一確定状態であることを検証する
        if !version.unchanged(&state) {
            if attempt + 1 < MAX_CONSISTENT_ATTEMPTS {
                tokio::task::yield_now().await;
                continue;
            }
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "勢力状態が更新中のため再取得してください",
            );
        }

        return Json(serde_json::json!({
            "id": frow.get::<i64, _>("id"),
            "name": frow.get::<String, _>("name"),
            "color_id": frow.get::<i64, _>("color_id"),
            "leader_user_id": leader_id,
            "initial_core_used": frow.get::<i64, _>("initial_core_used"),
            "territory_count": frow.get::<i64, _>("territory_count"),
            "core_count": frow.get::<i64, _>("core_count"),
            "allow_auto_paint": frow.get::<i64, _>("allow_auto_paint") != 0,
            "allow_member_declare_war": frow.get::<i64, _>("allow_member_declare_war") != 0,
            "allow_member_recolor": frow.get::<i64, _>("allow_member_recolor") != 0,
            "join_policy": frow.get::<i64, _>("join_policy"),
            "protection_remaining_ticks": frow.get::<i64, _>("protection_remaining_ticks"),
            "points": pts,
            "settlement_income": econ.income,
            "settlement_upkeep": econ.upkeep,
            "settlement_tribute_delta": econ.tribute_delta,
            "settlement_net": econ.net,
            "ap_refill_halved": pts < 0,
            "point_settlement_interval_ticks": rules_cfg.point_settlement_interval_ticks,
            "next_point_settlement_in_ticks": next_settlement_in,
            "point_ap_distribution_cost": rules_cfg.point_ap_distribution_cost,
            "point_ap_distribution_ticks": rules_cfg.point_ap_distribution_ticks,
            "point_ap_grant_cooldown_ticks": rules_cfg.point_ap_grant_cooldown_ticks,
            "ap_grant_cooldown_ticks": frow.get::<i64, _>("ap_grant_cooldown_ticks"),
            "members": members,
        }))
        .into_response();
    }
    api_err(
        StatusCode::SERVICE_UNAVAILABLE,
        "勢力状態が更新中のため再取得してください",
    )
}

pub async fn join_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };

    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "参加") {
        return r;
    }

    let season_id = state.current_season_id();
    let now = crate::db::now_rfc3339();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力参加TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "参加") {
        return r;
    }

    // トランザクション内で勢力情報・参加方式・現所属を確認
    let frow = match sqlx::query(
        "SELECT name, join_policy, leader_user_id, is_extinct FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力情報取得失敗", e),
    };
    let faction_name: String = frow.get("name");
    let join_policy: i64 = frow.get("join_policy");
    let target_leader_id: i64 = frow.get("leader_user_id");
    let is_extinct: i64 = frow.get("is_extinct");
    if is_extinct != 0 {
        return api_err(StatusCode::CONFLICT, "滅亡した勢力には参加できません");
    }
    if join_policy == JOIN_POLICY_APPROVAL {
        return api_err(
            StatusCode::FORBIDDEN,
            "この勢力は参加許可制です。参加申請を送信してください",
        );
    }
    if join_policy != JOIN_POLICY_OPEN {
        return api_err(
            StatusCode::FORBIDDEN,
            "この勢力は参加禁止に設定されているため参加できません",
        );
    }

    let username: String = match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("ユーザー名取得失敗", e),
    };

    // 無所属での確認を照合し、現所属は move_user_to_faction_tx 内で検証する。
    if let Err(r) = verify_faction_update_actor(&headers, uid, 0) {
        return r;
    }
    let (invalidated_notices, promoted_to_leader) = match move_user_to_faction_tx(
        state.current_game_rules().faction_max_members,
        &mut tx,
        uid,
        &username,
        faction_id,
        &faction_name,
        target_leader_id,
        season_id,
        &now,
    )
    .await
    {
        Ok(res) => res,
        Err(resp) => return resp,
    };

    // 短時間での参加・脱退連打による通知・行動ログスパムを抑止する（操作自体は許可）
    let suppress_join_notify = remaining_cooldown_secs(
        &state.faction_membership_notify_cooldown,
        &(uid, faction_id, true),
        crate::state::FACTION_MEMBERSHIP_NOTIFY_COOLDOWN_SECS,
    )
    .is_some();

    if !suppress_join_notify {
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &username, faction_id, "faction", &format!("「{}」参加", faction_name)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
    }
    if promoted_to_leader {
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &username, faction_id, "faction", &format!("「{}」新リーダー就任", faction_name)),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
    }

    let recipient_uids = match collect_faction_member_uids_except_ex(&mut *tx, faction_id, uid).await
    {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };

    if let Err(e) = tx.commit().await {
        return api_internal_err("勢力参加TXコミット失敗", e);
    }
    if !suppress_join_notify {
        state
            .faction_membership_notify_cooldown
            .insert((uid, faction_id, true), std::time::Instant::now());
    }
    state.invalidate_factions_cache();

    let _save = state.begin_notification_save();
    let mut pending_notifications: Vec<crate::db::NewUserNotification> = Vec::new();
    dispatch_invalidated_join_requests_ws(&state, uid, &username, &faction_name, &invalidated_notices);
    if !suppress_join_notify && !recipient_uids.is_empty() {
        let join_event = serde_json::json!({
            "type": "faction_member_joined",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "user_id": uid,
            "username": username,
        });
        state.send_event_to_users(&recipient_uids, encode_event_json(&join_event.to_string()));
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &recipient_uids,
            "faction",
            "メンバー参加",
            &format!("{} が勢力「{}」に参加しました", username, faction_name),
            None,
            None,
            None,
        ));
    }
    if promoted_to_leader {
        let transfer_event = serde_json::json!({
            "type": "faction_leader_transferred",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "new_leader_user_id": uid,
            "new_leader_username": username,
        });
        let frame = encode_event_json(&transfer_event.to_string());
        state.send_event_to_user(uid, frame.clone());
        state.send_event_to_users(&recipient_uids, frame);
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &recipient_uids,
            "faction",
            "勢力主交代",
            &format!("{} が勢力「{}」の新しい勢力主になりました", username, faction_name),
            None,
            None,
            None,
        ));
        let leader_msg = format!("あなたが勢力「{}」の新しい勢力主になりました", faction_name);
        state.enqueue_push_to_users(
            &[uid],
            "勢力主就任",
            leader_msg.clone(),
            "faction",
            format!("leader-{}", faction_id),
        );
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &[uid],
            "faction",
            "勢力主就任",
            &leader_msg,
            None,
            None,
            None,
        ));
    }
    let event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
        "joined_user_id": uid,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    dispatch_invalidated_join_requests_db(
        &state,
        season_id,
        Some(expected_map_gen),
        &username,
        &faction_name,
        &invalidated_notices,
    )
    .await;
    if !pending_notifications.is_empty() {
        state
            .persist_user_notifications_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &pending_notifications,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true, "faction_id": faction_id })).into_response()
    })
    .await
}


struct MemberPainterClear {
    uid: i64,
    diffs: Vec<(u16, u16, u32)>,
    payloads: Vec<(usize, Vec<u8>)>,
    cids: Vec<usize>,
}

impl MemberPainterClear {
    async fn prepare(state: &AppState, uid: i64, collect: bool) -> Result<Self, Response> {
        let (diffs, payloads, cids) = if collect {
            collect_clear_user_painter_payloads(state, uid).await?
        } else {
            Default::default()
        };
        Ok(Self { uid, diffs, payloads, cids })
    }

    // 所属変更と同じトランザクションで保存し、成功後にだけメモリへ反映する。
    async fn commit(
        self, state: &AppState, mut tx: sqlx::Transaction<'_, sqlx::Sqlite>, season_id: i64,
    ) -> Result<bool, Response> {
        if !self.payloads.is_empty() {
            crate::db::save_painter_chunks_in_tx(&mut tx, season_id, &self.payloads)
                .await.map_err(|e| api_internal_err("所属解除時の塗り記録クリア失敗", e))?;
        }
        tx.commit().await.map_err(|e| api_internal_err("所属解除TXコミット失敗", e))?;
        crate::api::admin::apply_user_painter_clear(state, self.uid, &self.diffs, &self.cids);
        Ok(!self.diffs.is_empty())
    }
}
pub async fn leave_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "脱退") {
        return r;
    }

    let season_id = state.current_season_id();
    let should_collect_painters: bool = match sqlx::query_scalar::<_, i64>(
        r#"
        SELECT 1
        FROM factions f
        JOIN users u ON u.id = ?
        WHERE f.id = ? AND f.season_id = ? AND f.leader_user_id != ?
          AND (
              u.faction_id = ?
              OR EXISTS (SELECT 1 FROM faction_members fm WHERE fm.faction_id = ? AND fm.user_id = ?)
          )
        LIMIT 1
        "#,
    )
    .bind(uid)
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .bind(faction_id)
    .bind(faction_id)
    .bind(uid)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt.is_some(),
        Err(e) => return api_internal_err("勢力脱退事前確認失敗", e),
    };
    let painters = match MemberPainterClear::prepare(&state, uid, should_collect_painters).await {
        Ok(plan) => plan,
        Err(resp) => return resp,
    };

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力脱退TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "脱退") {
        return r;
    }

    let actual_fid: i64 = match sqlx::query_scalar(
        r#"
        SELECT COALESCE(f.id, 0)
        FROM users u
        LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        WHERE u.id = ?
        "#,
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(fid)) => fid,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("ユーザー所属確認失敗", e),
    };
    if let Err(response) = verify_confirmed_actor(&headers, uid, actual_fid) {
        return response;
    }

    // 対象勢力が現在のシーズンに存在するか確認し、勢力主の脱退を禁止する
    let (faction_name, leader_user_id): (String, i64) = match sqlx::query_as(
        "SELECT name, leader_user_id FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力確認失敗", e),
    };

    if leader_user_id == uid {
        return api_err(
            StatusCode::BAD_REQUEST,
            "勢力主は脱退できません。他のメンバーへ勢力主を移譲するか、勢力を解散してください",
        );
    }

    if let Err(r) = crate::api::auth_api::verify_joined_generation(&mut tx, &headers, faction_id, uid).await {
        return r;
    }
    let del_res = match sqlx::query("DELETE FROM faction_members WHERE faction_id = ? AND user_id = ?")
        .bind(faction_id)
        .bind(uid)
        .execute(&mut *tx)
        .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("勢力メンバー削除失敗", e),
    };
    let upd_res = match sqlx::query(concat!(
        "UPDATE users SET faction_id = 0, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_sql!(),
        " WHERE id = ? AND faction_id = ?"
    ))
        .bind(uid)
        .bind(faction_id)
        .execute(&mut *tx)
        .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("ユーザー勢力解除失敗", e),
    };
    if del_res.rows_affected() == 0 && upd_res.rows_affected() == 0 {
        return api_err(StatusCode::BAD_REQUEST, "この勢力に所属していません");
    }

    let username: String = match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("ユーザー名取得失敗", e),
    };
    if let Err(r) = verify_removal_names(&headers, &username, &faction_name) {
        return r;
    }
    // 短時間での参加・脱退連打による通知・行動ログスパムを抑止する（操作自体は許可）
    let suppress_leave_notify = remaining_cooldown_secs(
        &state.faction_membership_notify_cooldown,
        &(uid, faction_id, false),
        crate::state::FACTION_MEMBERSHIP_NOTIFY_COOLDOWN_SECS,
    )
    .is_some();

    if !suppress_leave_notify {
        let leave_summary = format!("「{}」脱退", faction_name);
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &username, faction_id, "faction", &leave_summary),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }
    }

    if let Err(e) =
        crate::db::mark_user_action_notifications_read_in_tx(&mut tx, season_id, uid).await
    {
        return api_internal_err("勢力脱退に伴う通知既読化失敗", e);
    }

    let recipient_uids = match collect_faction_member_uids_except_ex(&mut *tx, faction_id, uid).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };

    let painters_cleared = match painters.commit(&state, tx, season_id).await {
        Ok(cleared) => cleared,
        Err(resp) => return resp,
    };
    if !suppress_leave_notify {
        state
            .faction_membership_notify_cooldown
            .insert((uid, faction_id, false), std::time::Instant::now());
    }
    state.invalidate_factions_cache();

    let _save = (!suppress_leave_notify && !recipient_uids.is_empty()).then(|| state.begin_notification_save());
    if !suppress_leave_notify && !recipient_uids.is_empty() {
        let leave_event = serde_json::json!({
            "type": "faction_member_left",
            "faction_id": faction_id,
            "faction_name": faction_name,
            "user_id": uid,
            "username": username,
        });
        state.send_event_to_users(&recipient_uids, encode_event_json(&leave_event.to_string()));
    }

    let event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
        "painters_cleared": painters_cleared,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    if !suppress_leave_notify && !recipient_uids.is_empty() {
        state
            .persist_user_notifications_bulk_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &recipient_uids,
                "faction",
                "メンバー脱退",
                &format!("{} が勢力「{}」から脱退しました", username, faction_name),
                None,
                None,
                None,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct TransferLeaderPayload {
    pub target_user_id: i64,
}

/// 勢力主権限を同一勢力の別メンバーへ移譲する
pub async fn transfer_faction_leader(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<TransferLeaderPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力主移譲") {
        return r;
    }

    let season_id = state.current_season_id();
    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("勢力主移譲TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力主移譲") {
        return r;
    }

    let (faction_name, leader_user_id): (String, i64) = match sqlx::query_as(
        "SELECT name, leader_user_id FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力確認失敗", e),
    };

    if let Err(r) = verify_faction_update_actor(&headers, uid, faction_id) {
        return r;
    }
    if leader_user_id != uid {
        return api_err(
            StatusCode::FORBIDDEN,
            "勢力主の移譲は勢力主のみ実行できます",
        );
    }
    if payload.target_user_id <= 0 || payload.target_user_id == uid {
        return api_err(
            StatusCode::BAD_REQUEST,
            "自分以外の勢力メンバーを指定してください",
        );
    }

    if let Err(r) = crate::api::auth_api::verify_joined_generation(&mut tx, &headers, faction_id, payload.target_user_id).await {
        return r;
    }
    let target_exists = match sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(payload.target_user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(opt) => opt.is_some(),
        Err(e) => return api_internal_err("移譲先メンバー確認失敗", e),
    };
    if !target_exists {
        return api_err(
            StatusCode::BAD_REQUEST,
            "移譲先のユーザーはこの勢力に所属していません",
        );
    }

    let actor_username: String = match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("ユーザー名取得失敗", e),
    };
    let target_username: String = match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(payload.target_user_id)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "移譲先のユーザーが見つかりません"),
        Err(e) => return api_internal_err("移譲先ユーザー名取得失敗", e),
    };

    let upd_leader = match sqlx::query(
        "UPDATE factions SET leader_user_id = ? WHERE id = ? AND leader_user_id = ?",
    )
    .bind(payload.target_user_id)
    .bind(faction_id)
    .bind(uid)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("勢力主更新失敗", e),
    };
    if upd_leader.rows_affected() != 1 {
        return api_err(StatusCode::CONFLICT, "勢力主の移譲に失敗しました");
    }

    if let Err(e) = sqlx::query(
        "UPDATE faction_members SET is_vice_leader = 0 WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(payload.target_user_id)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("新勢力主役職更新失敗", e);
    }

    // 元勢力主は一般メンバーへ降格し、そのまま脱退できるようにする
    if let Err(e) = sqlx::query(
        "UPDATE faction_members SET is_vice_leader = 0 WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(uid)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("元勢力主役職更新失敗", e);
    }
    if let Err(e) =
        crate::db::mark_user_action_notifications_read_in_tx(&mut tx, season_id, uid).await
    {
        return api_internal_err("勢力主移譲に伴う通知既読化失敗", e);
    }

    // 勢力主移譲直後の即分離独立・即再設立ループを防ぐため、元勢力主に設立/独立クールダウンを付与する
    let rules_cfg = state.current_game_rules();
    if let Err(resp) = set_faction_create_cooldown_tx(
        &mut tx,
        season_id,
        uid,
        rules_cfg.faction_create_cooldown_ticks,
    )
    .await
    {
        return resp;
    }

    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, uid, &actor_username, faction_id, "faction", &format!("「{}」勢力主移譲→{}", faction_name, target_username)),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, payload.target_user_id, &target_username, faction_id, "faction", &format!("「{}」新リーダー就任", faction_name)),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    let all_member_uids = match collect_faction_member_uids_ex(&mut *tx, faction_id).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };

    if let Err(e) = tx.commit().await {
        return api_internal_err("勢力主移譲TXコミット失敗", e);
    }
    state.invalidate_factions_cache();

    let _save = state.begin_notification_save();
    let transfer_event = serde_json::json!({
        "type": "faction_leader_transferred",
        "faction_id": faction_id,
        "faction_name": faction_name,
        "new_leader_user_id": payload.target_user_id,
        "new_leader_username": target_username,
        "actor_user_id": uid,
    });
    if !all_member_uids.is_empty() {
        state.send_event_to_users(
            &all_member_uids,
            encode_event_json(&transfer_event.to_string()),
        );
    }

    let leader_msg = format!("あなたが勢力「{}」の新しい勢力主になりました", faction_name);
    state.enqueue_push_to_users(
        &[payload.target_user_id],
        "勢力主就任",
        leader_msg.clone(),
        "faction",
        format!("leader-{}", faction_id),
    );
    let mut pending_notifications = AppState::build_bulk_user_notifications(
        &[payload.target_user_id],
        "faction",
        "勢力主就任",
        &leader_msg,
        None,
        None,
        None,
    );

    let other_uids: Vec<i64> = all_member_uids
        .into_iter()
        .filter(|&id| id != uid && id != payload.target_user_id)
        .collect();
    if !other_uids.is_empty() {
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &other_uids,
            "faction",
            "勢力主交代",
            &format!(
                "{} が勢力「{}」の新しい勢力主になりました",
                target_username, faction_name
            ),
            None,
            None,
            None,
        ));
    }

    let event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    state
        .persist_user_notifications_for_season_with_gen(
            season_id,
            Some(expected_map_gen),
            &pending_notifications,
        )
        .await;

    Json(serde_json::json!({
        "ok": true,
        "new_leader_user_id": payload.target_user_id,
    }))
    .into_response()
    })
    .await
}

/// 勢力主が勢力を自主解散し、盤面領土・外交・所属をすべて初期化する
pub async fn dissolve_faction(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let fid_u16 = match validate_faction_id_u16(faction_id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "勢力解散") {
        return r;
    }

    let season_id = state.current_season_id();
    let (faction_name, leader_user_id): (String, i64) = match sqlx::query_as(
        "SELECT name, leader_user_id FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(faction_id)
    .bind(season_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません"),
        Err(e) => return api_internal_err("勢力確認失敗", e),
    };

    if let Err(r) = verify_faction_update_actor(&headers, uid, faction_id) {
        return r;
    }
    if leader_user_id != uid {
        return api_err(
            StatusCode::FORBIDDEN,
            "勢力の解散は勢力主のみ実行できます",
        );
    }

    let username: String = match sqlx::query_scalar("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "ユーザーが見つかりません"),
        Err(e) => return api_internal_err("ユーザー名取得失敗", e),
    };

    let member_uids = match collect_faction_member_uids_ex(&state.pool, faction_id).await {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };
    let _save = state.begin_notification_save();
    let cleared_cells = match dissolve_and_sync(
        &state, season_id, fid_u16, &faction_name, Dissolution::Leader(uid, &username, &headers),
    ).await {
        Ok(count) => count,
        Err(resp) => return resp,
    };

    let other_member_uids: Vec<i64> = member_uids.into_iter().filter(|&id| id != uid).collect();
    let del_msg = if !other_member_uids.is_empty() {
        let msg = format!(
            "所属勢力「{}」が勢力主により解散されました",
            faction_name
        );
        state.enqueue_push_to_users(
            &other_member_uids,
            "勢力解散",
            msg.clone(),
            "faction",
            format!("dissolve-{}", faction_id),
        );
        Some(msg)
    } else {
        None
    };

    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    if let Some(del_msg) = del_msg {
        state
            .persist_user_notifications_bulk_for_season_with_gen(
                season_id,
                Some(expected_map_gen),
                &other_member_uids,
                "faction",
                "勢力解散",
                &del_msg,
                None,
                None,
                None,
            )
            .await;
    }

    Json(serde_json::json!({ "ok": true, "cleared_cells": cleared_cells })).into_response()
    })
    .await
}

#[derive(Deserialize)]
pub struct KickPayload {
    pub user_id: i64,
    #[serde(default)]
    pub expected_joined_gen: Option<i64>,
}

pub async fn kick_member(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(faction_id): Path<i64>,
    Json(payload): Json<KickPayload>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if payload.user_id == uid {
        return api_err(StatusCode::BAD_REQUEST, "自分自身を追放することはできません");
    }
    let Some(expected_joined_gen) = payload.expected_joined_gen.filter(|&g| g > 0) else {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "member_generation_mismatch",
            "メンバーの加入情報が不足しているため追放を中止しました。一覧を再取得して確認してください",
        );
    };
    super::super::run_uncancellable_mutation(async move {
    let action_guard = state.action_mutex.lock().await;
    if let Err(r) = ensure_active_phase(state.current_phase(), "追放") {
        return r;
    }

    let season_id = state.current_season_id();
    let should_collect_painters: bool = match sqlx::query_scalar::<_, i64>(
        r#"
        SELECT 1
        FROM factions f
        JOIN users op ON op.id = ?
        JOIN faction_members target_fm ON target_fm.faction_id = f.id AND target_fm.user_id = ?
        LEFT JOIN faction_members op_fm ON op_fm.faction_id = f.id AND op_fm.user_id = op.id
        WHERE f.id = ? AND f.season_id = ?
          AND f.leader_user_id != ?
          AND target_fm.joined_gen = ?
          AND op.faction_id = ?
          AND (f.leader_user_id = op.id OR COALESCE(op_fm.is_vice_leader, 0) != 0)
          AND (target_fm.is_vice_leader = 0 OR f.leader_user_id = op.id)
        LIMIT 1
        "#,
    )
    .bind(uid)
    .bind(payload.user_id)
    .bind(faction_id)
    .bind(season_id)
    .bind(payload.user_id)
    .bind(expected_joined_gen)
    .bind(faction_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(opt) => opt.is_some(),
        Err(e) => return api_internal_err("メンバー追放事前確認失敗", e),
    };
    let painters = match MemberPainterClear::prepare(&state, payload.user_id, should_collect_painters).await {
        Ok(plan) => plan,
        Err(resp) => return resp,
    };

    let mut tx = match crate::db::begin_immediate(&state.pool).await {
        Ok(t) => t,
        Err(e) => return api_internal_err("メンバー追放TX開始失敗", e),
    };
    if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
        return response;
    }
    if let Err(r) = ensure_active_phase(state.current_phase(), "追放") {
        return r;
    }

    // トランザクション内で操作者の所属・権限と勢力リーダーを再検証（TOCTOU 防止）
    let auth_row = match sqlx::query(
        r#"
        SELECT
            u.faction_id AS user_faction_id,
            f.name AS faction_name,
            f.leader_user_id,
            COALESCE(fm.is_vice_leader, 0) AS is_vice_leader
        FROM users u
        LEFT JOIN factions f ON f.id = ? AND f.season_id = ?
        LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
        WHERE u.id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("権限確認失敗", e),
    };
    let op_fid: i64 = auth_row.get("user_faction_id");
    if let Err(r) = verify_confirmed_actor(&headers, uid, op_fid) {
        return r;
    }
    let Some(faction_name) = auth_row.try_get::<String, _>("faction_name").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let Some(leader_id) = auth_row.try_get::<i64, _>("leader_user_id").ok() else {
        return api_err(StatusCode::NOT_FOUND, "勢力が見つかりません");
    };
    let op_is_leader = leader_id == uid;
    let op_is_vice: i64 = auth_row.get("is_vice_leader");
    if op_fid != faction_id || (!op_is_leader && op_is_vice == 0) {
        return api_err(StatusCode::FORBIDDEN, "メンバーを追放する権限がありません");
    }

    // リーダーは追放不可
    if payload.user_id == leader_id {
        return api_err(StatusCode::FORBIDDEN, "勢力リーダーは追放できません");
    }

    // 対象が副主の場合は勢力主のみ追放可能。また一覧取得時の加入世代とも一致することを確認する
    let target_row: Option<(i64, i64)> = match sqlx::query_as(
        "SELECT is_vice_leader, joined_gen FROM faction_members WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(payload.user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(v) => v,
        Err(e) => return api_internal_err("対象メンバー役職確認失敗", e),
    };
    let Some((target_vice, target_joined_gen)) = target_row else {
        return api_err(StatusCode::NOT_FOUND, "対象メンバーが見つかりません");
    };
    if target_joined_gen != expected_joined_gen {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "member_generation_mismatch",
            "対象メンバーが再加入するなど所属状態が変わっているため追放を中止しました。一覧を再取得して確認してください",
        );
    }
    if target_vice != 0 && !op_is_leader {
        return api_err(
            StatusCode::FORBIDDEN,
            "副主を追放できるのは勢力主のみです",
        );
    }

    let target_username_opt = match sqlx::query_scalar::<_, String>(
        "SELECT username FROM users WHERE id = ?",
    )
    .bind(payload.user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(u) => u,
        Err(e) => return api_internal_err("追放対象ユーザー名取得失敗", e),
    };
    let target_username_str =
        target_username_opt.unwrap_or_else(|| format!("ユーザー#{}", payload.user_id));
    if let Err(r) = verify_removal_names(&headers, &target_username_str, &faction_name) {
        return r;
    }

    let del_res = match sqlx::query(
        "DELETE FROM faction_members WHERE faction_id = ? AND user_id = ? AND joined_gen = ?",
    )
    .bind(faction_id)
    .bind(payload.user_id)
    .bind(expected_joined_gen)
    .execute(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("メンバー削除失敗", e),
    };
    if del_res.rows_affected() == 0 {
        return api_err_with_code(
            StatusCode::CONFLICT,
            "member_generation_mismatch",
            "対象メンバーの所属状態が変わっているため追放を中止しました。一覧を再取得して確認してください",
        );
    }
    if let Err(e) = sqlx::query(concat!(
        "UPDATE users SET faction_id = 0, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_sql!(),
        " WHERE id = ? AND faction_id = ?"
    ))
        .bind(payload.user_id)
        .bind(faction_id)
        .execute(&mut *tx)
        .await
    {
        return api_internal_err("ユーザー勢力解除失敗", e);
    }
    if let Err(e) = sqlx::query(
        "DELETE FROM faction_join_requests WHERE faction_id = ? AND user_id = ?",
    )
    .bind(faction_id)
    .bind(payload.user_id)
    .execute(&mut *tx)
    .await
    {
        return api_internal_err("追放対象参加申請削除失敗", e);
    }

    let actor_username = match sqlx::query_scalar::<_, String>("SELECT username FROM users WHERE id = ?")
        .bind(uid)
        .fetch_optional(&mut *tx)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) => format!("ユーザー#{}", uid),
        Err(e) => return api_internal_err("追放操作者名取得失敗", e),
    };
    if let Err(e) = insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season_id, payload.user_id, &target_username_str, faction_id, "faction", &format!(
            "「{}」追放（実行:{}）",
            faction_name, actor_username
        )).with_actor(uid),
    )
    .await
    {
        return api_internal_err("行動ログ記録失敗", e);
    }

    if let Err(e) =
        crate::db::mark_user_action_notifications_read_in_tx(&mut tx, season_id, payload.user_id)
            .await
    {
        return api_internal_err("メンバー追放に伴う通知既読化失敗", e);
    }

    // 追放された本人と、操作者以外の残存メンバーへ通知する
    let mut recipient_uids = match collect_faction_member_uids_except_ex(&mut *tx, faction_id, uid).await
    {
        Ok(uids) => uids,
        Err(resp) => return resp,
    };
    recipient_uids.push(payload.user_id);

    let painters_cleared = match painters.commit(&state, tx, season_id).await {
        Ok(cleared) => cleared,
        Err(resp) => return resp,
    };
    state.invalidate_factions_cache();

    let _save = state.begin_notification_save();
    let kick_event = serde_json::json!({
        "type": "faction_member_kicked",
        "faction_id": faction_id,
        "faction_name": faction_name,
        "user_id": payload.user_id,
        "username": target_username_str,
        "actor_user_id": uid,
    });
    state.send_event_to_users(&recipient_uids, encode_event_json(&kick_event.to_string()));
    let kicked_msg = format!("勢力「{}」から追放されました", faction_name);
    state.enqueue_push_to_users(
        &[payload.user_id],
        "勢力追放",
        kicked_msg.clone(),
        "faction",
        format!("kick-{}-{}", faction_id, payload.user_id),
    );
    let mut pending_notifications = AppState::build_bulk_user_notifications(
        &[payload.user_id],
        "faction",
        "勢力追放",
        &kicked_msg,
        None,
        None,
        None,
    );
    let other_member_uids: Vec<i64> = recipient_uids
        .into_iter()
        .filter(|&id| id != payload.user_id)
        .collect();
    if !other_member_uids.is_empty() {
        pending_notifications.extend(AppState::build_bulk_user_notifications(
            &other_member_uids,
            "faction",
            "メンバー追放",
            &format!(
                "{} が勢力「{}」から追放されました",
                target_username_str, faction_name
            ),
            None,
            None,
            None,
        ));
    }

    let event = serde_json::json!({
        "type": "faction_updated",
        "faction_id": faction_id,
        "painters_cleared": painters_cleared,
    });
    state.broadcast_event_frame(encode_event_json(&event.to_string()));
    let expected_map_gen = state.map_generation.load(Ordering::Acquire);
    drop(action_guard);

    state
        .persist_user_notifications_for_season_with_gen(
            season_id,
            Some(expected_map_gen),
            &pending_notifications,
        )
        .await;

    Json(serde_json::json!({ "ok": true })).into_response()
    })
    .await
}

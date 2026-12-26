use super::*;
use serde_json::{json, Value};

/// 指定シーズンの成立済み保護国関係一覧を返す
pub(super) async fn list_protectorates<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, i64, i64, String)>(
        "SELECT p.id, p.suzerain_faction_id, p.protectorate_faction_id, p.created_at
         FROM protectorates p
         JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
         JOIN factions fp ON fp.season_id = p.season_id AND fp.id = p.protectorate_faction_id AND fp.is_extinct = 0
         WHERE p.season_id = ?
         ORDER BY p.suzerain_faction_id ASC, p.id ASC",
    )
    .bind(season)
    .fetch_all(exec)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, suzerain_faction_id, protectorate_faction_id, created_at)| {
            json!({
                "id": id,
                "suzerain_faction_id": suzerain_faction_id,
                "protectorate_faction_id": protectorate_faction_id,
                "created_at": created_at,
            })
        })
        .collect())
}

/// 呼び出し元勢力の保護国再締結待機 Tick と、自勢力が関与する未処理提案一覧を返す
pub(super) async fn caller_protectorate_data(
    db: &mut sqlx::SqliteConnection,
    season: i64,
    fid: i64,
) -> Result<(i64, Vec<Value>), sqlx::Error> {
    if fid <= 0 {
        return Ok((0, Vec::new()));
    }
    let remaining: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT remaining_ticks FROM protectorate_cooldowns
                          WHERE season_id = ?1 AND faction_id = ?2 AND remaining_ticks > 0), 0)",
    )
    .bind(season)
    .bind(fid)
    .fetch_one(&mut *db)
    .await?;
    let rows = sqlx::query_as::<_, (i64, i64, i64, String, String)>(
        "SELECT id, suzerain_faction_id, protectorate_faction_id, initiated_by, created_at
         FROM protectorate_proposals
         WHERE season_id = ?1 AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2)
         ORDER BY id DESC",
    )
    .bind(season)
    .bind(fid)
    .fetch_all(&mut *db)
    .await?;
    let proposals = rows
        .into_iter()
        .map(
            |(id, suzerain_faction_id, protectorate_faction_id, initiated_by, created_at)| {
                json!({
                    "id": id,
                    "suzerain_faction_id": suzerain_faction_id,
                    "protectorate_faction_id": protectorate_faction_id,
                    "initiated_by": initiated_by,
                    "created_at": created_at,
                })
            },
        )
        .collect();
    Ok((remaining, proposals))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProtectorateAction {
    /// 保護国化の提案・要請（role: "suzerain" = 自分が宗主国として提案 / "protectorate" = 自分が保護国として要請）
    Propose {
        target_faction_id: i64,
        role: String,
    },
    /// 届いた保護国提案・要請への応答
    Respond {
        proposal_id: i64,
        accept: bool,
    },
    /// 送信済み提案・要請の取り下げ
    Cancel {
        proposal_id: i64,
    },
    /// 保護関係の解除（宗主国側からは平和的解除、保護国側からは独立戦争）
    Release {
        target_faction_id: i64,
        protectorate_id: i64,
        role: String,
    },
}

#[derive(Deserialize)]
pub struct ProtectorateConnectivityCession {
    pub from_faction_id: i64,
    pub to_faction_id: i64,
    pub spans: Vec<[u16; 3]>,
}

#[derive(Deserialize)]
pub struct ProtectorateConnectivityQuery {
    pub target_faction_id: i64,
    #[serde(default)]
    pub cessions: Vec<ProtectorateConnectivityCession>,
}

/// 保護国化の地理条件（直接隣接または同一海域の発進港連結）を軽量に事前照会する
pub async fn check_protectorate_connectivity(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<ProtectorateConnectivityQuery>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let (uid, mut tx) = match faction_read_session(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let caller_fid: i64 = match sqlx::query_scalar(
        "SELECT COALESCE(f.id, 0) FROM users u LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ? WHERE u.id = ?",
    )
    .bind(season_id)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(fid)) => fid,
        Ok(None) => return api_err(StatusCode::UNAUTHORIZED, "認証エラー"),
        Err(e) => return api_internal_err("ユーザー勢力確認失敗", e),
    };
    let map_generation = state.map_generation.load(Ordering::Acquire);
    let _ = tx.commit().await;

    if caller_fid <= 0 || payload.target_faction_id <= 0 || caller_fid == payload.target_faction_id {
        return Json(json!({
            "connected": false,
            "reason": "対象勢力が不正です",
            "board_version": format!("{season_id}:{map_generation}"),
        }))
        .into_response();
    }

    let (board_width, board_height) = {
        let board = state.board.read();
        (board.width, board.height)
    };
    if payload.cessions.len() > 2 {
        return api_err(StatusCode::BAD_REQUEST, "割譲条件は最大2方向までです");
    }
    let mut total_spans = 0usize;
    let mut term_list: Vec<crate::db::ceasefire_terms::CeasefireTerm> =
        Vec::with_capacity(payload.cessions.len());
    for c in payload.cessions {
        let valid_pair = (c.from_faction_id == caller_fid
            && c.to_faction_id == payload.target_faction_id)
            || (c.from_faction_id == payload.target_faction_id
                && c.to_faction_id == caller_fid);
        if !valid_pair {
            return api_err(StatusCode::BAD_REQUEST, "割譲条件の当事勢力が不正です");
        }
        if c.spans.is_empty() {
            continue;
        }
        let normalized = match crate::board::normalize_and_validate_spans(
            &c.spans,
            board_width,
            board_height,
        ) {
            Ok(s) => s,
            Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
        };
        total_spans = total_spans.saturating_add(normalized.len());
        if total_spans > crate::board::MAX_CESSION_SPANS {
            return api_err(StatusCode::BAD_REQUEST, "割譲スパン数が上限を超えています");
        }
        term_list.push(crate::db::ceasefire_terms::CeasefireTerm::Cession {
            from_faction_id: c.from_faction_id,
            to_faction_id: c.to_faction_id,
            spans: normalized,
            cell_count: 0,
            core_count: 0,
            bbox: None,
        });
    }

    let Ok(diag_permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "盤面評価処理が混雑しています。少し待ってから再試行してください",
        );
    };
    let board_arc = Arc::clone(&state.board);
    let target_fid = payload.target_faction_id;
    let conn_res = match tokio::task::spawn_blocking(move || {
        let _permit = diag_permit;
        let board = board_arc.read();
        if term_list.is_empty() {
            crate::db::ceasefire_terms::check_protectorate_connectivity_on_board(
                &board, caller_fid, target_fid,
            )
        } else {
            let overrides =
                crate::db::ceasefire_terms::build_cession_overrides_from_terms(&board, &term_list);
            crate::db::ceasefire_terms::check_protectorate_connectivity_with_overrides(
                &board, caller_fid, target_fid, &overrides,
            )
        }
    })
    .await
    {
        Ok(res) => res,
        Err(e) => return api_internal_err("保護国接続確認タスク失敗", e),
    };

    match conn_res {
        Ok(()) => Json(json!({
            "connected": true,
            "reason": serde_json::Value::Null,
            "board_version": format!("{season_id}:{map_generation}"),
        }))
        .into_response(),
        Err(reason) => Json(json!({
            "connected": false,
            "reason": reason,
            "board_version": format!("{season_id}:{map_generation}"),
        }))
        .into_response(),
    }
}

pub async fn change_protectorate(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(action): Json<ProtectorateAction>,
) -> Response {
    let initial_board = (
        state.current_season_id(),
        state.map_generation.load(Ordering::Acquire),
    );
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(uid) => uid,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
        match change(&state, &headers, uid, action, initial_board).await {
            Ok(r) | Err(r) => r,
        }
    })
    .await
}

/// 宗主国と保護国候補が保護関係を締結できるか全制約を検証する
async fn check_protectorate_eligibility(
    state: &AppState,
    tx: &mut sqlx::SqliteConnection,
    season: i64,
    suzerain: i64,
    protectorate: i64,
    max_subjects: u16,
    suzerain_rank_limit: u16,
) -> Result<(), Response> {
    let db_err = |e| api_internal_err("保護国条件の確認失敗", e);
    if suzerain <= 0 || protectorate <= 0 || suzerain == protectorate {
        return Err(api_err(StatusCode::BAD_REQUEST, "対象勢力が不正です"));
    }
    let stats_rows: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT id, territory_count, core_count
         FROM factions
         WHERE season_id = ?1 AND id IN (?2, ?3) AND is_extinct = 0",
    )
    .bind(season)
    .bind(suzerain)
    .bind(protectorate)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let suz_stats = stats_rows
        .iter()
        .find(|(id, _, _)| *id == suzerain)
        .map(|&(_, t, c)| (t, c));
    let prot_stats = stats_rows
        .iter()
        .find(|(id, _, _)| *id == protectorate)
        .map(|&(_, t, c)| (t, c));
    let (Some((suz_terr, suz_core)), Some((prot_terr, prot_core))) = (suz_stats, prot_stats) else {
        return Err(api_err(
            StatusCode::CONFLICT,
            "対象勢力が見つかりません",
        ));
    };

    // 保護国は同盟と併用不可
    let prot_in_alliance: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM alliance_members WHERE season_id = ?1 AND faction_id = ?2)",
    )
    .bind(season)
    .bind(protectorate)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if prot_in_alliance {
        return Err(api_err(
            StatusCode::CONFLICT,
            "同盟に加盟している勢力は保護国になれません",
        ));
    }

    // 保護国が既に他の保護国、または他国の宗主国でないこと（多段保護禁止）
    let prot_already_bound: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM protectorates p
            JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
            JOIN factions fp ON fp.season_id = p.season_id AND fp.id = p.protectorate_faction_id AND fp.is_extinct = 0
            WHERE p.season_id = ?1
              AND (p.protectorate_faction_id = ?2 OR p.suzerain_faction_id = ?2)
        )",
    )
    .bind(season)
    .bind(protectorate)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if prot_already_bound {
        return Err(api_err(
            StatusCode::CONFLICT,
            "既に保護国関係を持つ勢力は新たに保護国になれません",
        ));
    }

    // 宗主国が他国の保護国でないこと（多段保護禁止）
    let suz_is_protectorate: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM protectorates p
            JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
            JOIN factions fp ON fp.season_id = p.season_id AND fp.id = p.protectorate_faction_id AND fp.is_extinct = 0
            WHERE p.season_id = ?1 AND p.protectorate_faction_id = ?2
        )",
    )
    .bind(season)
    .bind(suzerain)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if suz_is_protectorate {
        return Err(api_err(
            StatusCode::CONFLICT,
            "保護国となっている勢力は他国の宗主国になれません",
        ));
    }

    // 保護国上限チェック（0 は無制限）
    if max_subjects > 0 {
        let current_subjects: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM protectorates p
             JOIN factions fs ON fs.season_id = p.season_id AND fs.id = p.suzerain_faction_id AND fs.is_extinct = 0
             JOIN factions fp ON fp.season_id = p.season_id AND fp.id = p.protectorate_faction_id AND fp.is_extinct = 0
             WHERE p.season_id = ?1 AND p.suzerain_faction_id = ?2",
        )
        .bind(season)
        .bind(suzerain)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if current_subjects >= i64::from(max_subjects) {
            return Err(api_err(
                StatusCode::CONFLICT,
                format!("保護国の保有上限（{max_subjects}勢力）に達しています"),
            ));
        }
    }

    // 宗主国のリアルタイムランキング順位上限チェック（0 は無制限）
    if suzerain_rank_limit > 0 {
        let in_top_ranks: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM (
                    SELECT id FROM factions
                    WHERE season_id = ?1 AND is_extinct = 0
                    ORDER BY territory_count DESC, core_count DESC, id ASC
                    LIMIT ?2
                ) WHERE id = ?3
            )",
        )
        .bind(season)
        .bind(i64::from(suzerain_rank_limit))
        .bind(suzerain)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if !in_top_ranks {
            return Err(api_err(
                StatusCode::CONFLICT,
                format!("保護国を持てるのはランキング上位 {suzerain_rank_limit} 勢力のみです"),
            ));
        }
    }

    // 宗主国は保護国よりリアルタイムランキング上位であること（順位上限 0 のときも常時適用）
    let suzerain_ranks_higher = (suz_terr, suz_core, std::cmp::Reverse(suzerain))
        > (prot_terr, prot_core, std::cmp::Reverse(protectorate));
    if !suzerain_ranks_higher {
        return Err(api_err(
            StatusCode::CONFLICT,
            "宗主国は保護国よりランキング上位である必要があります",
        ));
    }

    // クールダウン確認（双方とも待機中は新規締結不可）
    for (check_fid, label) in [(suzerain, "宗主国"), (protectorate, "保護国")] {
        let cd: Option<i64> = sqlx::query_scalar(
            "SELECT remaining_ticks FROM protectorate_cooldowns
             WHERE season_id = ?1 AND faction_id = ?2 AND remaining_ticks > 0",
        )
        .bind(season)
        .bind(check_fid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if let Some(ticks) = cd {
            return Err(api_err(
                StatusCode::CONFLICT,
                format!("{label}は保護国関係の再締結まであと {ticks} Tick 待機が必要です"),
            ));
        }
    }

    // 宗主国または宗主国の同盟国と保護国が交戦中でないこと
    let at_war: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM diplomacy_wars w
            WHERE w.season_id = ?1
              AND (
                  (w.faction_a = min(?2, ?3) AND w.faction_b = max(?2, ?3))
                  OR EXISTS (
                      SELECT 1 FROM alliance_members m1
                      JOIN alliance_members m2 ON m2.alliance_id = m1.alliance_id
                      WHERE m1.season_id = ?1 AND m1.faction_id = ?2
                        AND w.faction_a = min(m2.faction_id, ?3)
                        AND w.faction_b = max(m2.faction_id, ?3)
                  )
              )
        )",
    )
    .bind(season)
    .bind(suzerain)
    .bind(protectorate)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if at_war {
        return Err(api_err(
            StatusCode::CONFLICT,
            "交戦中の勢力（または宗主国の同盟国と交戦中の勢力）とは保護国関係を結べません",
        ));
    }

    // 領土が隣接しているか、同じ海域で発進港を通して繋がっていること
    let conn_res = {
        let board = state.board.read();
        crate::db::ceasefire_terms::check_protectorate_connectivity_on_board(
            &board,
            suzerain,
            protectorate,
        )
    };
    if let Err(msg) = conn_res {
        return Err(api_err(StatusCode::CONFLICT, msg));
    }

    Ok(())
}

async fn change(
    state: &AppState,
    headers: &HeaderMap,
    uid: i64,
    action: ProtectorateAction,
    initial_board: (i64, u64),
) -> Result<Response, Response> {
    let _guard = state.action_mutex.lock().await;
    ensure_active_phase(state.current_phase(), "保護国操作")?;
    let season = state.current_season_id();
    let db_err = |e| api_internal_err("保護国操作失敗", e);
    let conflict = || {
        api_err(
            StatusCode::CONFLICT,
            "保護国の状態が変わったか、対象が無効です",
        )
    };
    if initial_board != (state.current_season_id(), state.map_generation.load(Ordering::Acquire)) {
        return Err(conflict());
    }

    let mut tx = crate::db::begin_immediate(&state.pool)
        .await
        .map_err(db_err)?;
    verify_write_session(&mut tx, headers, uid).await?;
    ensure_active_phase(state.current_phase(), "保護国操作")?;

    let role = fetch_user_faction_role_ex(&mut *tx, season, uid).await?;
    let fid = role.faction_id;
    verify_expected_session_and_faction(headers, fid)?;
    if fid <= 0 || (!role.is_leader && !role.is_vice_leader) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "勢力主・副主のみ保護国操作ができます",
        ));
    }
    if !state
        .alliance_mutation_limiter
        .check_and_consume(&format!("prot:{fid}"))
    {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "短時間に保護国操作を連続実行しすぎています。しばらく待ってから再試行してください",
        ));
    }

    let mut release_sync = None;
    let rules = state.current_game_rules();
    let ev_tick = i64::from(state.current_tick_number());
    let ev_now = crate::db::now_rfc3339();
    let my_name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id = ? AND season_id = ?")
        .bind(fid)
        .bind(season)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(conflict)?;

    let mut notices: Vec<(Vec<i64>, &'static str, String)> = Vec::new();
    let mut notify_all = |users: Vec<i64>, title: &'static str, body: String| {
        if !users.is_empty() {
            notices.push((users, title, body));
        }
    };
    let recipient: Option<i64>;
    let mut private = false;
    let mut is_proposal_event = false;
    let mut independence_war_ctx: Option<(
        i64,
        String,
        crate::db::wars::DeclarationRecipients,
        bool,
        Vec<i64>,
    )> = None;

    let summary: String = match action {
        ProtectorateAction::Propose {
            target_faction_id,
            role: req_role,
        } => {
            private = true;
            is_proposal_event = true;
            let (suzerain, protectorate, initiated_by) = match req_role.as_str() {
                "suzerain" => (fid, target_faction_id, "suzerain"),
                "protectorate" => (target_faction_id, fid, "protectorate"),
                _ => {
                    return Err(api_err(
                        StatusCode::BAD_REQUEST,
                        "role は suzerain または protectorate で指定してください",
                    ))
                }
            };
            check_protectorate_eligibility(
                state,
                &mut tx,
                season,
                suzerain,
                protectorate,
                rules.protectorate_max_subjects,
                rules.protectorate_suzerain_rank_limit,
            )
            .await?;

            // 既存の同一ペアまたは逆向き提案をチェック
            let dup: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM protectorate_proposals
                    WHERE season_id = ?1
                      AND ((suzerain_faction_id = ?2 AND protectorate_faction_id = ?3)
                        OR (suzerain_faction_id = ?3 AND protectorate_faction_id = ?2))
                )",
            )
            .bind(season)
            .bind(suzerain)
            .bind(protectorate)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if dup {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "この勢力との間には既に保護国の提案・要請が存在します",
                ));
            }

            let pending_count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM protectorate_proposals
                 WHERE season_id = ?1 AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2)",
            )
            .bind(season)
            .bind(fid)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if pending_count >= 10 {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    "未処理の保護国提案・要請は上限（10件）に達しています",
                ));
            }

            sqlx::query(
                "INSERT INTO protectorate_proposals
                 (season_id, suzerain_faction_id, protectorate_faction_id, initiated_by, proposed_by_user_id, created_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(season)
            .bind(suzerain)
            .bind(protectorate)
            .bind(initiated_by)
            .bind(uid)
            .bind(&ev_now)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;

            recipient = Some(target_faction_id);
            let target_name: String =
                sqlx::query_scalar("SELECT name FROM factions WHERE id = ? AND season_id = ?")
                    .bind(target_faction_id)
                    .bind(season)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .unwrap_or_default();
            let (title, body, log_text) = if initiated_by == "suzerain" {
                (
                    "保護国化の提案",
                    format!(
                        "「{my_name}」から保護国化の提案が届きました。勢力の「保護国」タブで確認できます。"
                    ),
                    format!("「{target_name}」へ保護国化提案"),
                )
            } else {
                (
                    "保護の要請",
                    format!(
                        "「{my_name}」から保護国としての保護要請が届きました。勢力の「保護国」タブで確認できます。"
                    ),
                    format!("「{target_name}」へ保護要請"),
                )
            };
            notify_all(
                collect_faction_member_uids_ex(&mut *tx, target_faction_id).await?,
                title,
                body,
            );
            log_text
        }
        ProtectorateAction::Respond {
            proposal_id,
            accept,
        } => {
            let row: Option<(i64, i64, String)> = sqlx::query_as(
                "SELECT suzerain_faction_id, protectorate_faction_id, initiated_by
                 FROM protectorate_proposals
                 WHERE id = ?1 AND season_id = ?2",
            )
            .bind(proposal_id)
            .bind(season)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some((suzerain, protectorate, initiated_by)) = row else {
                return Err(conflict());
            };
            // 受信側のみ応答可能
            let expected_responder = if initiated_by == "suzerain" {
                protectorate
            } else {
                suzerain
            };
            let sender_fid = if initiated_by == "suzerain" {
                suzerain
            } else {
                protectorate
            };
            if fid != expected_responder {
                return Err(api_err(
                    StatusCode::FORBIDDEN,
                    "この提案へ応答できるのは受信側勢力のみです",
                ));
            }
            recipient = Some(sender_fid);
            let sender_name: String =
                sqlx::query_scalar("SELECT name FROM factions WHERE id = ? AND season_id = ?")
                    .bind(sender_fid)
                    .bind(season)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .unwrap_or_default();

            if !accept {
                private = true;
                sqlx::query("DELETE FROM protectorate_proposals WHERE id = ? AND season_id = ?")
                    .bind(proposal_id)
                    .bind(season)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                notify_all(
                    collect_faction_member_uids_ex(&mut *tx, sender_fid).await?,
                    "保護国提案の却下",
                    format!("「{my_name}」が保護国の提案・要請を却下しました。"),
                );
                format!("「{sender_name}」の保護国提案を却下")
            } else {
                check_protectorate_eligibility(
                    state,
                    &mut tx,
                    season,
                    suzerain,
                    protectorate,
                    rules.protectorate_max_subjects,
                    rules.protectorate_suzerain_rank_limit,
                )
                .await?;
                // 復旧済みの旧宗主国の行だけを同じ承認TX内で失効させる。
                sqlx::query(
                    "DELETE FROM protectorates WHERE season_id=?1 AND protectorate_faction_id=?2
                     AND suzerain_faction_id IN (SELECT id FROM factions WHERE season_id=?1 AND is_extinct<>0)",
                ).bind(season).bind(protectorate).execute(&mut *tx).await.map_err(db_err)?;
                sqlx::query(
                    "INSERT INTO protectorates
                     (season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                     VALUES (?, ?, ?, ?)",
                )
                .bind(season)
                .bind(suzerain)
                .bind(protectorate)
                .bind(&ev_now)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                // 成立に伴い、保護国側の全保護提案および同盟招待・加盟申請を自動整理
                sqlx::query(
                    "DELETE FROM protectorate_proposals
                     WHERE season_id = ?1
                       AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2
                            OR protectorate_faction_id = ?3)",
                )
                .bind(season)
                .bind(protectorate)
                .bind(suzerain)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                sqlx::query("DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?")
                    .bind(season)
                    .bind(protectorate)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                sqlx::query("DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?")
                    .bind(season)
                    .bind(protectorate)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;

                let (suz_name, prot_name) = if fid == suzerain {
                    (my_name.clone(), sender_name.clone())
                } else {
                    (sender_name.clone(), my_name.clone())
                };
                let payload = json!({
                    "suzerain_faction_id": suzerain,
                    "protectorate_faction_id": protectorate,
                    "suzerain_name": suz_name,
                    "protectorate_name": prot_name,
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut *tx,
                    season,
                    ev_tick,
                    "protectorate_formed",
                    Some(suzerain),
                    Some(protectorate),
                    &payload,
                    &ev_now,
                )
                .await
                .map_err(db_err)?;

                notify_all(
                    collect_faction_member_uids_ex(&mut *tx, sender_fid).await?,
                    "保護国関係の成立",
                    format!("「{prot_name}」が宗主国「{suz_name}」の保護国となりました。"),
                );
                format!("「{prot_name}」が宗主「{suz_name}」の保護国に")
            }
        }
        ProtectorateAction::Cancel { proposal_id } => {
            private = true;
            let row: Option<(i64, i64, String)> = sqlx::query_as(
                "SELECT suzerain_faction_id, protectorate_faction_id, initiated_by
                 FROM protectorate_proposals
                 WHERE id = ?1 AND season_id = ?2",
            )
            .bind(proposal_id)
            .bind(season)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some((suzerain, protectorate, initiated_by)) = row else {
                return Err(conflict());
            };
            let sender_fid = if initiated_by == "suzerain" {
                suzerain
            } else {
                protectorate
            };
            let target_fid = if initiated_by == "suzerain" {
                protectorate
            } else {
                suzerain
            };
            if fid != sender_fid {
                return Err(api_err(
                    StatusCode::FORBIDDEN,
                    "送信側勢力のみ提案を取り下げられます",
                ));
            }
            sqlx::query("DELETE FROM protectorate_proposals WHERE id = ? AND season_id = ?")
                .bind(proposal_id)
                .bind(season)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            recipient = Some(target_fid);
            notify_all(
                collect_faction_member_uids_ex(&mut *tx, target_fid).await?,
                "保護国提案の取り下げ",
                format!("「{my_name}」が保護国の提案・要請を取り下げました。"),
            );
            "保護国提案を取下".into()
        }
        ProtectorateAction::Release {
            target_faction_id,
            protectorate_id: expected_rel_id,
            role: expected_role,
        } => {
            if expected_role != "suzerain" && expected_role != "protectorate" {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "role は suzerain または protectorate で指定してください",
                ));
            }
            let row: Option<(i64, i64, i64)> = sqlx::query_as(
                "SELECT id, suzerain_faction_id, protectorate_faction_id
                 FROM protectorates
                 WHERE season_id = ?1
                   AND ((suzerain_faction_id = ?2 AND protectorate_faction_id = ?3)
                     OR (suzerain_faction_id = ?3 AND protectorate_faction_id = ?2))",
            )
            .bind(season)
            .bind(fid)
            .bind(target_faction_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some((rel_id, suzerain, protectorate)) = row else {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "保護国関係が更新されました。最新の状態を再取得してやり直してください",
                ));
            };
            let actual_role = if fid == suzerain {
                "suzerain"
            } else {
                "protectorate"
            };
            // 確認時点の関係IDと自勢力の立場が一致しない場合は、解除・戦争・通知を確定させずに再取得を促す
            if expected_rel_id <= 0 || rel_id != expected_rel_id || expected_role != actual_role {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "保護国関係または立場が更新されました。最新の状態を再取得してやり直してください",
                ));
            }
            if fid != suzerain {
                // 独立戦争を伴う解除は、変更前に両勢力が現シーズンに存在し is_extinct=0 であることを同一TXで確認する
                let alive_count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM factions
                     WHERE season_id = ?1 AND id IN (?2, ?3) AND is_extinct = 0",
                )
                .bind(season)
                .bind(protectorate)
                .bind(suzerain)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
                if alive_count != 2 {
                    return Err(api_err(
                        StatusCode::CONFLICT,
                        "対象勢力の状態が更新されました。最新の状態を再取得してやり直してください",
                    ));
                }
            }
            recipient = Some(target_faction_id);
            let target_name: String =
                sqlx::query_scalar("SELECT name FROM factions WHERE id = ? AND season_id = ?")
                    .bind(target_faction_id)
                    .bind(season)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .unwrap_or_default();

            // 解除前の共同参戦資格が変わり得る相手だけを再照合する。
            let before = if fid == suzerain && !state.board.read().cell_encirclement.is_empty() {
                Some(crate::db::support::load_in_tx(&mut tx, season, &Default::default()).await.map_err(db_err)?)
            } else {
                None
            };
            sqlx::query("DELETE FROM protectorates WHERE id = ? AND season_id = ?")
                .bind(rel_id)
                .bind(season)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;

            if fid == suzerain {
                // 宗主国側からの平和的保護解除
                if let Some(before) = before {
                    let support = crate::db::support::load_in_tx(&mut tx, season, &Default::default()).await.map_err(db_err)?;
                    let mut owners = std::collections::HashSet::new();
                    for (&pair, allies) in &before {
                        if support.get(&pair) != Some(allies) {
                            owners.extend([pair.0, pair.1]);
                        }
                    }
                    if !owners.is_empty() {
                        let wars = sqlx::query_as::<_, (u16, u16)>(
                            "SELECT faction_a,faction_b FROM diplomacy_wars WHERE season_id=?",
                        ).bind(season).fetch_all(&mut *tx).await.map_err(db_err)?.into_iter().collect();
                        let plan = crate::board::plan_supply_after_diplomacy(
                            &state.board.read(), Some(&owners), &wars, &support, rules.supply_cut_abandon_ticks > 0,
                        );
                        crate::db::delete_encirclement_cells_in_tx(&mut tx, season, &plan.removed).await.map_err(db_err)?;
                        crate::db::upsert_encirclement_cells_in_tx(&mut tx, season, &plan.upserts).await.map_err(db_err)?;
                        release_sync = Some(plan);
                    }
                }
                if rules.protectorate_rejoin_cooldown_ticks > 0 {
                    sqlx::query(
                        "INSERT OR REPLACE INTO protectorate_cooldowns (season_id, faction_id, remaining_ticks)
                         VALUES (?, ?, ?)",
                    )
                    .bind(season)
                    .bind(fid)
                    .bind(rules.protectorate_rejoin_cooldown_ticks)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                let payload = json!({
                    "suzerain_faction_id": suzerain,
                    "protectorate_faction_id": protectorate,
                    "suzerain_name": my_name,
                    "protectorate_name": target_name,
                    "reason": "released",
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut *tx,
                    season,
                    ev_tick,
                    "protectorate_ended",
                    Some(suzerain),
                    Some(protectorate),
                    &payload,
                    &ev_now,
                )
                .await
                .map_err(db_err)?;
                notify_all(
                    collect_faction_member_uids_ex(&mut *tx, protectorate).await?,
                    "保護国関係の解除",
                    format!("宗主国「{my_name}」が保護国関係を解除しました。"),
                );
                format!("「{target_name}」の保護解除")
            } else {
                // 保護国側からの解除 → 宗主国への自動開戦（独立戦争）
                if rules.protectorate_rejoin_cooldown_ticks > 0 {
                    sqlx::query(
                        "INSERT OR REPLACE INTO protectorate_cooldowns (season_id, faction_id, remaining_ticks)
                         VALUES (?, ?, ?)",
                    )
                    .bind(season)
                    .bind(fid)
                    .bind(rules.protectorate_rejoin_cooldown_ticks)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
                let (fa, fb) = war_pair(protectorate as u16, suzerain as u16);
                sqlx::query(
                    "DELETE FROM diplomacy_truces WHERE season_id = ? AND faction_a = ? AND faction_b = ?",
                )
                .bind(season)
                .bind(fa)
                .bind(fb)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "DELETE FROM ceasefire_proposals
                     WHERE season_id = ? AND ((from_faction_id = ? AND to_faction_id = ?)
                                           OR (from_faction_id = ? AND to_faction_id = ?))",
                )
                .bind(season)
                .bind(protectorate)
                .bind(suzerain)
                .bind(suzerain)
                .bind(protectorate)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
                let my_prot_ticks: i64 = sqlx::query_scalar(
                    "SELECT protection_remaining_ticks FROM factions WHERE id = ? AND season_id = ?",
                )
                .bind(protectorate)
                .bind(season)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?
                .unwrap_or(0);
                // 同一TX内で設立保護が正の値から0へ変化した全勢力（自動参戦した同盟国を含む）を正確に集約する
                let protected_before: Vec<i64> = sqlx::query_scalar(
                    "SELECT id FROM factions WHERE season_id = ? AND protection_remaining_ticks > 0 ORDER BY id",
                )
                .bind(season)
                .fetch_all(&mut *tx)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "UPDATE factions SET protection_remaining_ticks = 0
                     WHERE season_id = ? AND id IN (?, ?) AND protection_remaining_ticks > 0",
                )
                .bind(season)
                .bind(protectorate)
                .bind(suzerain)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;

                let payload = json!({
                    "suzerain_faction_id": suzerain,
                    "protectorate_faction_id": protectorate,
                    "suzerain_name": target_name,
                    "protectorate_name": my_name,
                    "reason": "independence",
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut *tx,
                    season,
                    ev_tick,
                    "protectorate_ended",
                    Some(suzerain),
                    Some(protectorate),
                    &payload,
                    &ev_now,
                )
                .await
                .map_err(db_err)?;

                let war_id = crate::db::wars::declare_at_tick(
                    &mut tx,
                    season,
                    protectorate,
                    suzerain,
                    &ev_now,
                    ev_tick,
                )
                .await
                .map_err(db_err)?;
                let mut broken_prot_fids: Vec<i64> = Vec::new();
                if !protected_before.is_empty() {
                    let mut qb = sqlx::QueryBuilder::new(
                        "SELECT id FROM factions WHERE season_id = ",
                    );
                    qb.push_bind(season);
                    qb.push(" AND protection_remaining_ticks = 0 AND id IN (");
                    let mut sep = qb.separated(", ");
                    for id in &protected_before {
                        sep.push_bind(*id);
                    }
                    sep.push_unseparated(") ORDER BY id");
                    broken_prot_fids = qb
                        .build_query_as::<(i64,)>()
                        .fetch_all(&mut *tx)
                        .await
                        .map_err(db_err)?
                        .into_iter()
                        .map(|(id,)| id)
                        .collect();
                }
                let war_recipients = crate::db::wars::declaration_recipients(
                    &mut tx,
                    war_id,
                    uid,
                    protectorate,
                    suzerain,
                )
                .await
                .map_err(db_err)?;

                // 当事国・宗主国同盟国への永続化通知を登録
                let prot_broken_suffix = if my_prot_ticks > 0 {
                    "（保護期間解除）"
                } else {
                    ""
                };
                let party_msg = format!(
                    "保護国「{my_name}」が宗主国「{target_name}」からの保護を解除し、独立戦争を宣言しました{prot_broken_suffix}"
                );
                // Push 配信先からは除外した宣言者も、履歴には既読で含める。
                let mut history_users = war_recipients.users[0].clone();
                history_users.push(uid);
                let party_rows = AppState::build_bulk_user_notifications(
                    &history_users,
                    "war",
                    "独立戦争・開戦！",
                    &party_msg,
                    None,
                    None,
                    Some(uid),
                );
                crate::db::insert_user_notifications_in_tx(&mut tx, season, &party_rows)
                    .await
                    .map_err(db_err)?;
                if !war_recipients.users[2].is_empty() {
                    let ally_rows = AppState::build_bulk_user_notifications(
                        &war_recipients.users[2],
                        "war",
                        "同盟国の防衛",
                        &format!(
                            "同盟国「{target_name}」に対して保護国「{my_name}」が独立戦争を宣言しました。停戦中の相手を除き自動参戦します。"
                        ),
                        None,
                        None,
                        Some(uid),
                    );
                    crate::db::insert_user_notifications_in_tx(&mut tx, season, &ally_rows)
                        .await
                        .map_err(db_err)?;
                }

                independence_war_ctx = Some((
                    suzerain,
                    target_name.clone(),
                    war_recipients,
                    my_prot_ticks > 0,
                    broken_prot_fids,
                ));
                format!(
                    "「{my_name}」が「{target_name}」から独立・開戦"
                )
            }
        }
    };

    let mut log = PlayerLogInput::new(season, uid, &role.username, fid, "diplomacy", &summary);
    if let Some(target) = recipient {
        log = log.with_target(target);
    }
    if private {
        log = log.with_visibility(LOG_VISIBILITY_DIPLOMACY_PARTIES);
    }
    insert_player_log(&mut *tx, log).await.map_err(db_err)?;

    for (users, title, body) in &notices {
        let rows = AppState::build_bulk_user_notifications(
            users,
            "faction",
            title,
            body,
            None,
            None,
            Some(uid),
        );
        crate::db::insert_user_notifications_in_tx(&mut tx, season, &rows)
            .await
            .map_err(db_err)?;
    }

    let audience = if private {
        Some(
            sqlx::query_scalar::<_, i64>(
                "SELECT user_id FROM faction_members WHERE faction_id IN (?, ?)",
            )
            .bind(fid)
            .bind(recipient.ok_or_else(conflict)?)
            .fetch_all(&mut *tx)
            .await
            .map_err(db_err)?,
        )
    } else {
        None
    };

    tx.commit().await.map_err(db_err)?;
    if let Some(plan) = release_sync {
        state.board.write().apply_supply_tick_sync_in_place(&plan);
    }

    if !private {
        state.invalidate_diplomacy_cache();
        state.invalidate_factions_cache();
    }

    for (mut users, title, body) in notices {
        users.retain(|&id| id != uid);
        if users.is_empty() {
            continue;
        }
        state.send_event_to_users(
            &users,
            encode_event_json(
                &json!({
                    "type": if is_proposal_event { "protectorate_proposed" } else { "protectorate_notice" },
                    "title": title,
                    "message": body,
                })
                .to_string(),
            ),
        );
        state.enqueue_push_to_users(
            &users,
            title,
            body,
            "faction",
            format!("protectorate-{title}-{fid}"),
        );
    }

    if let Some((suzerain_fid, suzerain_name, war_recipients, prot_broken, broken_prot_fids)) =
        independence_war_ctx
    {
        let war_event = encode_event_json(
            &json!({
                "type": "war_declared",
                "attacker_allies": war_recipients.attacker_allies.iter().copied().collect::<Vec<_>>(),
                "defender_allies": war_recipients.defender_allies.iter().copied().collect::<Vec<_>>(),
                "attacker_faction_id": fid,
                "attacker_name": my_name,
                "defender_faction_id": suzerain_fid,
                "defender_name": suzerain_name,
                "attacker_protection_broken": prot_broken,
                "protection_broken_faction_ids": broken_prot_fids,
                "by_user": role.username,
                "actor_user_id": uid,
                "from_independence": true,
            })
            .to_string(),
        );
        state.broadcast_event_frame(war_event);
        let prot_suffix = if prot_broken { "（保護期間解除）" } else { "" };
        if !war_recipients.users[0].is_empty() {
            state.enqueue_push_to_users(
                &war_recipients.users[0],
                "独立戦争・開戦！",
                format!(
                    "保護国「{my_name}」が宗主国「{suzerain_name}」からの保護を解除し、独立戦争を宣言しました{prot_suffix}"
                ),
                "war",
                format!("independence-war-{fid}-{suzerain_fid}"),
            );
        }
        if !war_recipients.users[2].is_empty() {
            state.enqueue_push_to_users(
                &war_recipients.users[2],
                "同盟国の防衛",
                format!(
                    "同盟国「{suzerain_name}」に対して保護国「{my_name}」が独立戦争を宣言しました。停戦中の相手を除き自動参戦します。"
                ),
                "war",
                format!("independence-war-ally-{fid}-{suzerain_fid}"),
            );
        }
    }

    state.invalidate_encirclement_cache();
    let event = encode_event_json(r#"{"type":"protectorate_changed"}"#);
    if let Some(users) = audience {
        state.send_event_to_users(&users, event);
    } else {
        state.broadcast_event_frame(event);
        state.broadcast_event_frame(encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
    }

    Ok(Json(json!({"ok": true})).into_response())
}

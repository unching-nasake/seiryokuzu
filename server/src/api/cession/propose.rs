use super::super::*;
use super::{count_outgoing_cessions, format_cession_cells, MAX_OUTGOING_CESSIONS_PER_FACTION};
use crate::board::normalize_and_validate_spans;
use crate::db::{insert_player_log, serialize_highlight_spans, PlayerLogInput};

#[derive(Clone, Copy)]
enum CessionCreateDirection {
    Offer,
    Request,
}

#[derive(Deserialize)]
pub struct CessionProposePayload {
    pub target_faction_id: i64,
    pub mode: String,
    #[serde(default)]
    pub spans: Vec<[u16; 3]>,
    #[serde(default)]
    pub expected_core_count: Option<u32>,
}

/// 領土割譲の提案 (`Offer`) および要求 (`Request`) の作成共通処理
async fn create_cession_proposal(
    addr: SocketAddr,
    state: Arc<AppState>,
    headers: HeaderMap,
    direction: CessionCreateDirection,
    other_fid: i64,
    raw_mode: String,
    spans: Vec<[u16; 3]>,
    expected_core_count: Option<u32>,
    agreed_debt_floor: Option<i64>,
) -> Response {
    let is_req = matches!(direction, CessionCreateDirection::Request);
    let action_verb = if is_req { "要求" } else { "提案" };

    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let other_fid_u16 = match validate_faction_id_u16(other_fid) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let req_mode = raw_mode.trim().to_string();
    if req_mode != "partial" && req_mode != "all" {
        return api_err(
            StatusCode::BAD_REQUEST,
            "割譲種別は partial または all を指定してください",
        );
    }

    crate::api::run_uncancellable_mutation(async move {
        let req_mode = req_mode.as_str();
        let lifecycle = state.season_lifecycle_lock.read().await;
        let generation = state.map_generation.load(Ordering::Acquire);
        if let Err(r) = ensure_active_phase(
            state.current_phase(),
            if is_req {
                "領土割譲を要求"
            } else {
                "領土割譲を提案"
            },
        ) {
            return r;
        }

        let (board_width, board_height) = {
            let b = state.board.read();
            (b.width, b.height)
        };
        let normalized_spans = if req_mode == "partial" {
            let spans = match normalize_and_validate_spans(&spans, board_width, board_height) {
                Ok(s) => s,
                Err(msg) => return api_err(StatusCode::BAD_REQUEST, msg),
            };
            if spans.is_empty() {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    if is_req {
                        "割譲を要求する領土を選択してください"
                    } else {
                        "割譲する領土を選択してください"
                    },
                );
            }
            spans
        } else {
            Vec::new()
        };

        let season_id = state.current_season_id();
        // 読み取り専用チェックを BEGIN IMMEDIATE の前に実行し、無効・大規模要求での書き込みロック占有を防ぐ
        let UserFactionRole {
            username: _,
            faction_id: op_fid,
            leader_user_id: leader_opt,
            is_leader,
            is_vice_leader,
        } = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
            Ok(role) => role,
            Err(resp) => return resp,
        };
        if !super::matches_cession_owner(&headers, op_fid) {
            return api_err(StatusCode::CONFLICT, "セッションまたは所属勢力が変わりました。再確認してください");
        }
        if op_fid <= 0 || leader_opt.is_none() || (!is_leader && !is_vice_leader) {
            return api_err(
                StatusCode::FORBIDDEN,
                format!(
                    "領土割譲の{}には勢力主または副主権限が必要です",
                    action_verb
                ),
            );
        }
        if op_fid == other_fid {
            return api_err(
                StatusCode::BAD_REQUEST,
                if is_req {
                    "自勢力へ領土割譲を要求することはできません"
                } else {
                    "自勢力へ領土を割譲することはできません"
                },
            );
        }

        let my_fid = match validate_faction_id_u16(op_fid) {
            Ok(id) => id,
            Err(r) => return r,
        };

        let (from_fid, to_fid, direction_str, eval_fid, adj_fid) = if is_req {
            (other_fid, op_fid, "request", other_fid_u16, my_fid)
        } else {
            (op_fid, other_fid, "offer", my_fid, other_fid_u16)
        };

        let check_proposal = async |is_leader: bool| {
            if req_mode == "all" && !is_req && !is_leader {
                return Err(api_err(
                    StatusCode::FORBIDDEN,
                    "全領土の割譲（併合）を提案できるのは勢力主のみです",
                ));
            }
            let target_extinct: Option<i64> = match sqlx::query_scalar(
                "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(other_fid)
            .bind(season_id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(opt) => opt,
                Err(e) => {
                    return Err(api_internal_err(
                        if is_req {
                            "要求先勢力確認失敗"
                        } else {
                            "割譲先勢力確認失敗"
                        },
                        e,
                    ));
                }
            };
            let Some(target_is_extinct) = target_extinct else {
                return Err(api_err(
                    StatusCode::NOT_FOUND,
                    if is_req {
                        "指定された要求先勢力が見つかりません"
                    } else {
                        "指定された割譲先勢力が見つかりません"
                    },
                ));
            };
            if target_is_extinct != 0 {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    if is_req {
                        "要求先の勢力は滅亡しているため割譲を要求できません"
                    } else {
                        "割譲先の勢力は滅亡しているため割譲を提案できません"
                    },
                ));
            }
            let op_extinct: Option<i64> = match sqlx::query_scalar(
                "SELECT is_extinct FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(op_fid)
            .bind(season_id)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(opt) => opt,
                Err(e) => return Err(api_internal_err("自勢力滅亡状態確認失敗", e)),
            };
            if op_extinct.unwrap_or(1) != 0 {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "自勢力は滅亡しているため割譲操作できません",
                ));
            }

            if let Some(remain) = remaining_cooldown_secs(
                &state.cession_reject_cooldown,
                &(op_fid, other_fid, is_req),
                crate::state::CESSION_REJECT_COOLDOWN_SECS,
            ) {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "割譲{}が却下された直後のため、あと{}は再{}できません",
                        action_verb,
                        format_cooldown_remaining(remain),
                        action_verb
                    ),
                ));
            }
            if let Some(remain) = remaining_cooldown_secs(
                &state.cession_accept_cooldown,
                &(from_fid, to_fid),
                crate::state::CESSION_ACCEPT_COOLDOWN_SECS,
            ) {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "この勢力と割譲が成立した直後のため、あと{}は再{}できません",
                        format_cooldown_remaining(remain),
                        action_verb
                    ),
                ));
            }
            if let Some(remain) = remaining_cooldown_secs(
                &state.cession_cancel_cooldown,
                &(op_fid, other_fid, is_req),
                crate::state::CESSION_CANCEL_COOLDOWN_SECS,
            ) {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "割譲{}を取り下げた直後のため、あと{}は再{}できません",
                        action_verb,
                        format_cooldown_remaining(remain),
                        action_verb
                    ),
                ));
            }

            let outgoing_cnt: i64 = match count_outgoing_cessions(&state.pool, season_id, op_fid).await
            {
                Ok(c) => c,
                Err(e) => {
                    return Err(api_internal_err(
                        if is_req {
                            "送信中割譲要求数確認失敗"
                        } else {
                            "送信中割譲提案数確認失敗"
                        },
                        e,
                    ));
                }
            };
            if outgoing_cnt >= MAX_OUTGOING_CESSIONS_PER_FACTION {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "同時に送信できる割譲提案・要求は1勢力あたり最大{}件までです",
                        MAX_OUTGOING_CESSIONS_PER_FACTION
                    ),
                ));
            }
            let dup_exists: bool = match sqlx::query_scalar::<_, i64>(
                "SELECT 1 FROM cession_proposals WHERE season_id = ? AND from_faction_id = ? AND to_faction_id = ? AND direction = ? LIMIT 1",
            )
            .bind(season_id)
            .bind(from_fid)
            .bind(to_fid)
            .bind(direction_str)
            .fetch_optional(&state.pool)
            .await
            {
                Ok(opt) => opt.is_some(),
                Err(e) => {
                    return Err(api_internal_err(
                        if is_req {
                            "割譲要求重複確認失敗"
                        } else {
                            "割譲提案重複確認失敗"
                        },
                        e,
                    ));
                }
            };
            if dup_exists {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    format!("既にこの勢力へ割譲を{}済みです", action_verb),
                ));
            }
            if req_mode == "all" {
                let limit = state.current_game_rules().faction_max_members;
                if limit > 0 {
                    let incoming = super::member_count(&state.pool, from_fid).await
                        .map_err(|e| api_internal_err("割譲元勢力メンバー数取得失敗", e))?;
                    factions::check_faction_capacity(&state.pool, to_fid, incoming, limit).await?;
                }
            }
            Ok(())
        };
        if let Err(resp) = check_proposal(is_leader).await {
            return resp;
        }
        let Ok(permit) = state.encirclement_diag_sem.clone().try_acquire_owned() else {
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "盤面評価処理が混雑しています。少し待ってから再試行してください",
            );
        };
        if !state.cession_send_limiter.has_token(&op_fid.to_string())
            || !state
                .cession_eval_limiter
                .check_and_consume(&op_fid.to_string())
        {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                "短時間に割譲提案・要求を連続送信しすぎています。しばらく待ってから再試行してください",
            );
        }

        let eval_state = Arc::clone(&state);
        let req_mode_owned = req_mode.to_string();
        let expected_spans = if !is_req && req_mode == "partial" && expected_core_count.is_some() {
            Some(normalized_spans.clone())
        } else {
            None
        };
        let spans_for_eval = normalized_spans;
        let (eval, is_adjacent, snapshot, bulk_epoch) = match tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let board = eval_state.board.read();
            let snapshot = eval_state.snapshot_version.load(Ordering::Acquire);
            let bulk_epoch = eval_state.preview_bulk_epoch.load(Ordering::Acquire);
            let eval = board.evaluate_cession_proposal_active_only(
                eval_fid,
                &req_mode_owned,
                &spans_for_eval,
            );
            let is_adjacent = eval.active_cell_count > 0
                && board.is_spans_adjacent_to_faction(&eval.active_spans, adj_fid);
            (eval, is_adjacent, snapshot, bulk_epoch)
        })
        .await
        {
            Ok(res) => res,
            Err(e) => {
                return api_internal_err(
                    if is_req {
                        "割譲要求評価タスク失敗"
                    } else {
                        "割譲提案評価タスク失敗"
                    },
                    e,
                );
            }
        };
        drop(lifecycle);

        // 承諾時に盤面は再評価する。提案の権限・世代・件数制限は直列化して再確認する。
        let action_guard = state.action_mutex.lock().await;
        if state.current_season_id() != season_id
            || state.map_generation.load(Ordering::Acquire) != generation
            || state.preview_bulk_epoch.load(Ordering::Acquire) != bulk_epoch
            || !state.preview_unchanged(snapshot, [eval_fid, adj_fid])
        {
            return api_err(StatusCode::CONFLICT, "盤面が更新されました。再度お試しください");
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), action_verb) {
            return r;
        }
        let role = match fetch_user_faction_role_ex(&state.pool, season_id, uid).await {
            Ok(role) => role,
            Err(resp) => return resp,
        };
        if role.faction_id != op_fid || role.leader_user_id.is_none() || !(role.is_leader || role.is_vice_leader) {
            return api_err(StatusCode::FORBIDDEN, "領土割譲の権限がありません");
        }
        let username = role.username;
        let is_leader = role.is_leader;

        if let Err(resp) = check_proposal(is_leader).await {
            return resp;
        }
        // 部分割譲の申し出（offer）では確認時の有効座標・中核数と登録直前の正本を照合する。
        // 重ね塗り数だけの変化は従来どおり照合対象に含めず承認時の値を使う。
        if !is_req && req_mode == "partial" {
            if let Some(expected_cores) = expected_core_count {
                let confirmed_mismatch = eval.active_core_count != expected_cores
                    || expected_spans
                        .as_deref()
                        .is_some_and(|exp| eval.active_spans != exp);
                if confirmed_mismatch {
                    return api_err(
                        StatusCode::CONFLICT,
                        "確認後に割譲対象の領土または中核数が変わりました。範囲を維持したまま最新の内容を再確認して提案してください",
                    );
                }
            }
        }
        if eval.from_total_territory == 0 || eval.active_cell_count == 0 {
            return api_err(
                StatusCode::BAD_REQUEST,
                if is_req {
                    "要求可能な相手勢力領土がありません"
                } else {
                    "割譲可能な自勢力領土がありません"
                },
            );
        }

        if req_mode == "partial" {
            if eval.active_spans.len() > crate::board::MAX_CESSION_SPANS {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "割譲範囲のスパン数が上限（{}件）を超えています",
                        crate::board::MAX_CESSION_SPANS
                    ),
                );
            }
            if eval.active_cell_count >= eval.from_total_territory {
                if !is_req && !is_leader {
                    return api_err(
                        StatusCode::FORBIDDEN,
                        "全領土の割譲（併合）を提案できるのは勢力主のみです",
                    );
                }
                return api_err(
                    StatusCode::CONFLICT,
                    if is_req {
                        "選択範囲が相手勢力の全領土に及んでいます。併合を要求する場合は「全領土を選択（併合要求）」から併合として要求してください"
                    } else {
                        "選択範囲が自勢力の全領土に及んでいます。併合を提案する場合は「全領土を選択（併合）」から併合として提案してください"
                    },
                );
            }
            if eval.active_core_count >= eval.from_total_cores {
                return api_err(
                    StatusCode::BAD_REQUEST,
                    if is_req {
                        "部分割譲要求では相手勢力の中核マスをすべて指定することはできません。最低1マスの中核を残すか、全領土割譲（併合）を選択してください"
                    } else {
                        "部分割譲では自勢力の中核マスをすべて手放すことはできません。最低1マスの中核を残すか、全領土割譲（併合）を選択してください"
                    },
                );
            }
        }
        if !is_adjacent {
            return api_err(
                StatusCode::BAD_REQUEST,
                if is_req {
                    "要求対象の領土が自勢力の領土と接していません（隣接しているか、双方が同じ海域の沿岸を含んでいる必要があります）"
                } else {
                    "割譲対象の領土が割譲先勢力の領土と接していません（隣接しているか、双方が同じ海域の沿岸を含んでいる必要があります）"
                },
            );
        }
        let effective_mode = req_mode;
        let stored_agreed_debt_floor: Option<i64> = if is_req && effective_mode == "all" {
            match agreed_debt_floor {
                Some(floor) if floor <= 0 => Some(floor),
                Some(_) => {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "同意する負債下限額は0または負の整数で指定してください",
                    );
                }
                None => {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "併合要求では相手の勢力ポイント残高を確認した同意額が必要です。画面を再読み込みして再試行してください",
                    );
                }
            }
        } else {
            None
        };

        let mut tx = match crate::db::begin_immediate(&state.pool).await {
            Ok(t) => t,
            Err(e) => {
                return api_internal_err(
                    if is_req {
                        "割譲要求TX開始失敗"
                    } else {
                        "割譲提案TX開始失敗"
                    },
                    e,
                );
            }
        };
        if let Err(response) = verify_write_session(&mut tx, &headers, uid).await {
            return response;
        }
        if let Err(r) = ensure_active_phase(state.current_phase(), action_verb) {
            return r;
        }

        if let Some(floor) = stored_agreed_debt_floor {
            let from_points: i64 = match sqlx::query_scalar::<_, i64>(
                "SELECT points FROM factions WHERE id = ? AND season_id = ?",
            )
            .bind(from_fid)
            .bind(season_id)
            .fetch_optional(&mut *tx)
            .await
            {
                Ok(Some(pts)) => pts,
                Ok(None) => return api_err(StatusCode::NOT_FOUND, "相手勢力が見つかりません"),
                Err(e) => return api_internal_err("相手勢力ポイント取得失敗", e),
            };
            let actual_debt = from_points.min(0);
            if actual_debt < floor {
                return api_err(
                    StatusCode::CONFLICT,
                    format!(
                        "相手勢力の負債が同意した上限額を超えています（現在残高: {}）。最新残高を確認して再度要求してください",
                        from_points
                    ),
                );
            }
        }

        let stored_spans_json = if effective_mode == "all" {
            "[]".to_string()
        } else {
            match serde_json::to_string(&eval.active_spans) {
                Ok(s) => s,
                Err(e) => return api_internal_err("割譲範囲シリアライズ失敗", e),
            }
        };
        let bbox_json = serde_json::to_string(&eval.bbox).unwrap_or_else(|_| "null".to_string());
        let now = crate::db::now_rfc3339();

        let insert_res = match sqlx::query(
            r#"
            INSERT OR IGNORE INTO cession_proposals
            (season_id, from_faction_id, to_faction_id, proposed_by, direction, mode, target_spans, cell_count, core_count, bbox_json, created_at, agreed_debt_floor)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(season_id)
        .bind(from_fid)
        .bind(to_fid)
        .bind(uid)
        .bind(direction_str)
        .bind(effective_mode)
        .bind(&stored_spans_json)
        .bind(eval.active_cell_count as i64)
        .bind(eval.active_core_count as i64)
        .bind(&bbox_json)
        .bind(&now)
        .bind(stored_agreed_debt_floor)
        .execute(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => {
                return api_internal_err(
                    if is_req {
                        "割譲要求登録失敗"
                    } else {
                        "割譲提案登録失敗"
                    },
                    e,
                );
            }
        };
        if insert_res.rows_affected() == 0 {
            return api_err(
                StatusCode::CONFLICT,
                format!("既にこの勢力へ割譲を{}済みです", action_verb),
            );
        }
        if !state
            .cession_send_limiter
            .check_and_consume(&op_fid.to_string())
        {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                "短時間に割譲提案・要求を連続送信しすぎています。しばらく待ってから再試行してください",
            );
        }
        let proposal_id = insert_res.last_insert_rowid();

        let (from_faction_name, to_faction_name) =
            match collect_faction_names_pair_ex(&mut *tx, season_id, from_fid, to_fid).await {
                Ok(names) => names,
                Err(resp) => return resp,
            };
        let party_uids =
            match collect_two_factions_member_uids_ex(&mut *tx, from_fid, to_fid).await {
                Ok(uids) => uids,
                Err(resp) => return resp,
            };
        let responder_members = match factions::faction_member_roles(&mut tx, other_fid).await {
            Ok(rows) => rows,
            Err(e) => return api_internal_err("相手勢力メンバー取得失敗", e),
        };
        let responder_member_uids: Vec<i64> = responder_members.iter().map(|&(id, _)| id).collect();

        let count_desc = format_cession_cells(eval.active_cell_count);
        let (other_faction_name, op_faction_name) = if is_req {
            (&from_faction_name, &to_faction_name)
        } else {
            (&to_faction_name, &from_faction_name)
        };
        let log_summary = if effective_mode == "all" {
            format!(
                "「{}」へ併合{}（{}）",
                other_faction_name, action_verb, count_desc.trim()
            )
        } else {
            format!(
                "「{}」へ割譲{}（{}）",
                other_faction_name, action_verb, count_desc.trim()
            )
        };
        let hl_json = serialize_highlight_spans(&eval.active_spans);
        if let Err(e) = insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season_id, uid, &username, op_fid, "diplomacy", &log_summary)
                .with_target(other_fid)
                .with_visibility(LOG_VISIBILITY_DIPLOMACY_PARTIES)
                .with_cells(hl_json.as_deref()),
        )
        .await
        {
            return api_internal_err("行動ログ記録失敗", e);
        }

        let notif_title = match (is_req, effective_mode == "all") {
            (false, true) => "割譲提案（併合）",
            (false, false) => "割譲提案",
            (true, true) => "割譲要求（併合）",
            (true, false) => "割譲要求",
        };
        let notif_msg = if effective_mode == "all" {
            format!(
                "「{}」から全領土 {}の割譲（併合）{}が届いています",
                op_faction_name, count_desc, action_verb
            )
        } else {
            format!(
                "「{}」から領土 {}の割譲{}が届いています",
                op_faction_name, count_desc, action_verb
            )
        };
        // 割譲提案・要求通知を同一TX内で永続化し、WS配信後の即応答による幽霊未読通知レースを防ぐ
        if !responder_member_uids.is_empty() {
            let pending_notifs: Vec<crate::db::NewUserNotification> = responder_members
                .iter()
                .map(|&(member_uid, can_ces)| crate::db::NewUserNotification {
                    user_id: member_uid,
                    kind: "cession".to_string(),
                    title: notif_title.to_string(),
                    message: notif_msg.clone(),
                    action_kind: if can_ces {
                        Some("cession_offer".to_string())
                    } else {
                        None
                    },
                    action_target_id: if can_ces { Some(proposal_id) } else { None },
                    highlight_cells: None,
                    is_read: false,
                })
                .collect();
            if let Err(e) =
                crate::db::insert_user_notifications_in_tx(&mut tx, season_id, &pending_notifs)
                    .await
            {
                return api_internal_err("割譲提案通知保存失敗", e);
            }
        }

        // action_mutex 内で公開前に無効化する。ロールバック時は次回の再照会だけが増える。
        state.empty_cession_seasons.remove(&eval_fid);
        if let Err(e) = tx.commit().await {
            return api_internal_err(
                if is_req {
                    "割譲要求TXコミット失敗"
                } else {
                    "割譲提案TXコミット失敗"
                },
                e,
            );
        }

        if !party_uids.is_empty() {
            let event = serde_json::json!({
                "type": "cession_proposed",
                "id": proposal_id,
                "from_faction_id": from_fid,
                "to_faction_id": to_fid,
                "from_faction_name": from_faction_name,
                "to_faction_name": to_faction_name,
                "direction": direction_str,
                "mode": effective_mode,
                "cell_count": eval.active_cell_count,
                "core_count": eval.active_core_count,
                "actor_user_id": uid,
            });
            state.send_event_to_users(&party_uids, encode_event_json(&event.to_string()));
        }

        if !responder_member_uids.is_empty() {
            let push_tag = if is_req {
                format!("ces-req-{}", proposal_id)
            } else {
                format!("ces-prop-{}", proposal_id)
            };
            state.enqueue_push_to_users(
                &responder_member_uids,
                notif_title,
                notif_msg,
                "cession",
                push_tag,
            );
        }

        if !party_uids.is_empty() {
            state.send_event_to_users(&party_uids, encode_event_json(PUBLIC_LOG_UPDATED_EVENT_JSON));
        }
        drop(action_guard);

        Json(serde_json::json!({
            "ok": true,
            "id": proposal_id,
            "direction": direction_str,
            "mode": effective_mode,
            "cell_count": eval.active_cell_count,
            "core_count": eval.active_core_count,
        }))
        .into_response()
    })
    .await
}

pub async fn propose_cession(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CessionProposePayload>,
) -> Response {
    create_cession_proposal(
        addr,
        state,
        headers,
        CessionCreateDirection::Offer,
        payload.target_faction_id,
        payload.mode,
        payload.spans,
        payload.expected_core_count,
        None,
    )
    .await
}

#[derive(Deserialize)]
pub struct CessionRequestPayload {
    pub from_faction_id: i64,
    pub mode: String,
    #[serde(default)]
    pub spans: Vec<[u16; 3]>,
    #[serde(default)]
    pub agreed_debt_floor: Option<i64>,
}

/// 他勢力に対して、相手領土の一部または全領土を自勢力へ割譲するよう要求する
pub async fn request_cession(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<CessionRequestPayload>,
) -> Response {
    create_cession_proposal(
        addr,
        state,
        headers,
        CessionCreateDirection::Request,
        payload.from_faction_id,
        payload.mode,
        payload.spans,
        None,
        payload.agreed_debt_floor,
    )
    .await
}

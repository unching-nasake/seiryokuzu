use super::*;
mod conference;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WarAction {
    Join {
        #[serde(default)]
        expected_immediate: Option<Vec<i64>>,
        #[serde(default)]
        expected_waiting: Option<Vec<i64>>,
    },
    RequestJoin { recipient: i64 },
    Propose,
    Conference,
    ConferenceDetail { demand_id:i64 },
    Demand { recipient: i64, terms: Vec<crate::db::ceasefire_terms::CeasefireTermInput> },
    Decide { demand_id: i64, decision: conference::Decision, terms_display_version: Option<u32> },
    Convene { recipient: i64, demands: Vec<i64>, terms_display_version: Option<u32> },
    // 未対応サーバーで条件が無視されないよう、条件付き送信は専用の操作名も受け付ける。
    #[serde(alias = "propose_with_terms")]
    ProposeTo {
        recipient: i64,
        #[serde(default)]
        terms: Vec<crate::db::ceasefire_terms::CeasefireTermInput>,
    },
    Respond { offer_id: i64, accept: bool, expected_terms_version: Option<String> },
    Cancel { offer_id: i64 },
}

pub async fn change_campaign(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(war): Path<i64>,
    Json(action): Json<WarAction>,
) -> Response {
    if matches!(action, WarAction::Conference | WarAction::ConferenceDetail { .. }) {
        let ip = extract_client_ip_with_config(addr, &headers, &state.config);
        if let Err(r) = check_read_rate_limit(&state, &ip) { return r; }
        let id = match action { WarAction::ConferenceDetail { demand_id } => Some(demand_id), _ => None };
        return match conference::read(&state, &headers, war, id).await { Ok(r) | Err(r) => r };
    }
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
        match change(&state, &headers, uid, war, action, || chrono::Utc::now().timestamp_millis()).await {
            Ok(r) | Err(r) => r,
        }
    })
    .await
}

pub(super) async fn change(
    state: &AppState,
    headers: &HeaderMap,
    uid: i64,
    war: i64,
    action: WarAction,
    now_ms: impl FnOnce() -> i64,
) -> Result<Response, Response> {
    let _guard = state.action_mutex.lock().await;
    ensure_active_phase(state.current_phase(), "戦争操作")?;
    let season = state.current_season_id();
    let db = |e| api_internal_err("戦争操作失敗", e);
    let stale = || {
        api_err(
            StatusCode::CONFLICT,
            "参戦資格がないか、戦争の状態が変わりました",
        )
    };
    let prepared = match &action {
        WarAction::ProposeTo { recipient, terms } | WarAction::Demand { recipient, terms } if !terms.is_empty() => {
            let role = fetch_user_faction_role_ex(&state.pool, season, uid).await?;
            verify_confirmed_actor(headers, uid, role.faction_id)?;
            if !role.is_leader && !role.is_vice_leader { return Err(stale()); }
            let inputs = super::diplomacy::prepare_terms(state, role.faction_id, *recipient, terms).await?;
            Some((role.faction_id, inputs))
        }
        _ => None,
    };
    let acceptance = if let WarAction::Respond {
        offer_id, accept: true, expected_terms_version: Some(expected),
    } = &action {
        let role = fetch_user_faction_role_ex(&state.pool, season, uid).await?;
        verify_confirmed_actor(headers, uid, role.faction_id)?;
        if !role.is_leader && !role.is_vice_leader { return Err(stale()); }
        let (sender, raw, expires, effective): (i64, String, i64, i64) = sqlx::query_as(
            "SELECT sender,terms_json,expires_tick,effective_tick FROM war_offers o
             JOIN campaigns c ON c.id=o.war_id CROSS JOIN membership_clock
             WHERE c.season_id=? AND o.war_id=? AND o.id=? AND recipient=? AND expires_tick>ticks
             AND EXISTS(SELECT 1 FROM war_joint j WHERE j.war_id=o.war_id
               AND j.rep_a IN (sender,recipient) AND j.rep_b IN (sender,recipient))",
        ).bind(season).bind(war).bind(offer_id).bind(role.faction_id)
            .fetch_optional(&state.pool).await.map_err(db)?.ok_or_else(stale)?;
        let evaluation = super::diplomacy::evaluate_joint_acceptance(state, &raw, expected).await?;
        Some((sender, role.faction_id, raw, expires, effective, evaluation))
    } else { None };
    let mut tx = crate::db::begin_immediate(&state.pool).await.map_err(db)?;
    verify_write_session(&mut tx, headers, uid).await?;
    ensure_active_phase(state.current_phase(), "戦争操作")?;
    let role = fetch_user_faction_role_ex(&mut *tx, season, uid).await?;
    let fid = role.faction_id;
    verify_confirmed_actor(headers, uid, fid)?;
    if fid <= 0 || (!role.is_leader && !role.is_vice_leader) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "勢力主・副主のみ操作できます",
        ));
    }
    if matches!(action, WarAction::Demand { .. } | WarAction::Decide { .. }) {
        let (parties, label) = if let WarAction::Demand { recipient, .. } = action {
            let (owner, inputs) = prepared.ok_or_else(|| api_err(StatusCode::BAD_REQUEST,"要求条件を指定してください"))?;
            if owner != fid { return Err(stale()); }
            let (own, enemy) = conference::representatives(&mut tx, season, war, fid, recipient).await?;
            let (_, due) = super::diplomacy::proposal_window(&mut tx, state, season, war, own, enemy).await?;
            let tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1").fetch_one(&mut *tx).await.map_err(db)?;
            let terms = super::diplomacy::finish_terms(state, &mut tx, season, due-tick, inputs, war).await?;
            conference::submit(&mut tx, war, fid, recipient, own, enemy, &terms).await?
        } else if let WarAction::Decide { demand_id, decision, terms_display_version } = action {
            let rows = conference::list(&mut tx, season, war, fid).await?;
            conference::decide(&mut tx, &rows, demand_id, fid, decision, terms_display_version).await?
        } else { unreachable!() };
        let recipients: Vec<i64> = sqlx::query_scalar("SELECT DISTINCT user_id FROM faction_members WHERE user_id!=? AND faction_id IN (?,?,?,?)")
            .bind(uid).bind(parties[0]).bind(parties[1]).bind(parties[2]).bind(parties[3]).fetch_all(&mut *tx).await.map_err(db)?;
        let viewers: Vec<(i64,i64)> = sqlx::query_as(
            "SELECT m.user_id,m.faction_id FROM faction_members m JOIN factions f ON f.id=m.faction_id
             WHERE f.season_id=? AND m.faction_id IN (?,?,?,?) AND (m.is_vice_leader=1 OR f.leader_user_id=m.user_id)")
            .bind(season).bind(parties[0]).bind(parties[1]).bind(parties[2]).bind(parties[3])
            .fetch_all(&mut *tx).await.map_err(db)?;
        let war_title = crate::db::wars::campaign_title(&mut tx, war).await.map_err(db)?;
        let body = format!("「{war_title}」 講和会議：{label}");
        let notices = AppState::build_bulk_user_notifications(&recipients,"war","講和会議",&body,None,None,None);
        let ids = crate::db::insert_user_notifications_returning_ids_in_tx(&mut tx, season, &notices).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        let generation = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
        for (user_id, faction_id) in viewers {
            let event = serde_json::json!({"type":"conference_changed","war_id":war,"season_id":season,
                "user_id":user_id,"faction_id":faction_id,"map_generation":generation});
            state.send_event_to_users(&[user_id], encode_event_json(&event.to_string()));
        }
        for (user_id, id) in ids {
            let event = serde_json::json!({"type":"campaign_notice","kind":"war","title":"講和会議",
                "message":body,"server_id":id,"war_id":war,"season_id":season,"user_id":user_id});
            state.send_event_to_users(&[user_id], encode_event_json(&event.to_string()));
        }
        return Ok(Json(serde_json::json!({"ok":true})).into_response());
    }
    if let WarAction::RequestJoin { recipient } = action {
        // 開戦時の同盟席が残り、この戦線で交戦中の同陣営からだけ要請できる。
        let (attacking, name, target, last): (bool, String, String, Option<i64>) = sqlx::query_as(
            "SELECT a.attacking, f.name, t.name, b.join_requested_at_ms FROM war_roster a
             JOIN war_roster b ON b.war_id=a.war_id AND b.attacking=a.attacking
                 AND b.alliance_id=a.alliance_id
             JOIN factions f ON f.id=a.fid AND f.season_id=?1 AND f.is_extinct=0
             JOIN factions t ON t.id=b.fid AND t.season_id=?1 AND t.is_extinct=0
             WHERE a.war_id=?2 AND a.fid=?3 AND a.joined AND b.fid=?4 AND NOT b.joined
               AND EXISTS(SELECT 1 FROM diplomacy_wars w WHERE w.season_id=?1
                   AND w.war_id=?2 AND ?3 IN (w.faction_a,w.faction_b))",
        )
        .bind(season).bind(war).bind(fid).bind(recipient)
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(stale)?;
        if !crate::db::wars::has_invitation(&mut *tx, season, recipient, Some(war), None)
            .await.map_err(db)?
            || crate::db::wars::preview_join_opponents(&mut tx, season, war, recipient)
                .await.map_err(db)?.0.is_empty()
        {
            return Err(stale());
        }
        // BEGIN IMMEDIATE 下で判定し、通知・ログと一緒に確定する。戦役終了時は名簿とともに消える。
        let now = now_ms();
        let interval = crate::state::CAMPAIGN_JOIN_REQUEST_COOLDOWN_SECS as i64 * 1000;
        if let Some(last) = last {
            let remaining = last.saturating_add(interval).saturating_sub(now);
            if remaining > 0 {
                let seconds = remaining.saturating_add(999) / 1000;
                return Err((StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({
                    "code": "join_request_cooldown", "retry_after_ms": remaining,
                    "error": format!("この同盟国には要請済みです。あと{}で再送できます",
                        format_cooldown_remaining(seconds)),
                }))).into_response());
            }
        }
        sqlx::query("UPDATE war_members SET join_requested_at_ms=? WHERE war_id=? AND fid=?")
            .bind(now).bind(war).bind(recipient).execute(&mut *tx).await.map_err(db)?;
        let recipients: Vec<i64> = sqlx::query_scalar(
            "SELECT m.user_id FROM faction_members m JOIN factions f ON f.id=m.faction_id
             WHERE f.id=? AND (m.user_id=f.leader_user_id OR m.is_vice_leader)",
        ).bind(recipient).fetch_all(&mut *tx).await.map_err(db)?;
        if recipients.is_empty() {
            return Err(stale());
        }
        let (title, side) = if attacking { ("参戦要請", "侵略側") } else { ("防衛参戦要請", "防衛側") };
        let war_title = crate::db::wars::campaign_title(&mut tx, war).await.map_err(db)?;
        let body = format!("同盟国「{name}」から「{war_title}」（{side}）への参戦要請が届きました。参戦は任意です。");
        let log = format!("「{war_title}」 「{name}」から「{target}」へ{title}");
        insert_player_log(
            &mut *tx,
            PlayerLogInput::new(season, uid, &role.username, fid, "diplomacy", &log),
        ).await.map_err(db)?;
        let notices = AppState::build_bulk_user_notifications(
            &recipients, "war", title, &body, None, None, None,
        );
        let ids = crate::db::insert_user_notifications_returning_ids_in_tx(&mut tx, season, &notices).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        // 要請では戦況を更新しない。宛先以外への再取得通知も不要。
        send_campaign_notice(state, season, war, &ids, format!("campaign-join-{season}-{war}-{recipient}"),
            &recipients, title, body, "war", true);
        return Ok(Json(serde_json::json!({"ok":true, "retry_after_ms":interval})).into_response());
    }
    let now = crate::db::now_rfc3339();
    let joining = matches!(action, WarAction::Join { .. });
    if let WarAction::Join {
        ref expected_immediate,
        ref expected_waiting,
    } = action
    {
        if expected_immediate.is_none() || expected_waiting.is_none() {
            return Err(api_err(StatusCode::CONFLICT, "画面を更新し、即時参戦・待機の相手を再確認してください"));
        }
        {
            let eligible = crate::db::wars::has_invitation(&mut *tx, season, fid, Some(war), None)
                .await
                .map_err(db)?;
            if !eligible {
                return Err(stale());
            }
            let (actual_imm, actual_wait) =
                crate::db::wars::preview_join_opponents(&mut tx, season, war, fid)
                    .await
                    .map_err(db)?;
            let normalize = |opt: &Option<Vec<i64>>| -> Vec<i64> {
                let mut v: Vec<i64> = opt
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .copied()
                    .filter(|&id| id > 0)
                    .collect();
                v.sort_unstable();
                v.dedup();
                v
            };
            let exp_imm = normalize(expected_immediate);
            let exp_wait = normalize(expected_waiting);
            if actual_imm != exp_imm || actual_wait != exp_wait {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "参戦相手の構成が変わりました。戦況を確認して再度お試しください",
                ));
            }
        }
    }
    let broken = if joining {
        crate::db::wars::join_invited_with_protection_changes(
            &mut tx, season, war, fid, &now, i64::from(state.current_tick_number()),
        ).await.map_err(db)?.ok_or_else(stale)?
    } else { Vec::new() };
    // 旧形式では相手が一意のときだけ提案できる。回答・取消は保存済みの相手に固定する。
    let target = match action {
        WarAction::ProposeTo { recipient, .. } | WarAction::Convene { recipient, .. } => Some(recipient),
        WarAction::Respond { offer_id, .. } | WarAction::Cancel { offer_id } => Some(
            sqlx::query_scalar::<_, i64>("SELECT CASE WHEN sender=?1 THEN recipient ELSE sender END
                FROM war_offers WHERE id=?2 AND war_id=?3 AND ?1 IN (sender,recipient)")
                .bind(fid).bind(offer_id).bind(war).fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(stale)?
        ),
        _ => None,
    };
    let a = fid;
    let b = if joining { fid } else {
        let opponents: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT CASE WHEN rep_a=?1 THEN rep_b ELSE rep_a END
             FROM war_joint j JOIN campaigns c ON j.war_id=c.id
             WHERE j.war_id=?2 AND c.season_id=?3 AND ?1 IN (rep_a,rep_b)")
            .bind(fid).bind(war).bind(season).fetch_all(&mut *tx).await.map_err(db)?;
        if opponents.is_empty() {
            return Err(api_err(StatusCode::FORBIDDEN, "陣営の代表勢力のみ一括停戦できます"));
        }
        target.or_else(|| (opponents.len()==1).then(|| opponents[0]))
            .filter(|id| opponents.contains(id)).ok_or_else(stale)?
    };
    let accepting = matches!(action, WarAction::Respond { accept: true, .. });
    let recipients:Vec<i64>=sqlx::query_scalar("SELECT DISTINCT user_id FROM faction_members WHERE user_id!=?1 AND
        (faction_id IN (?2,?3) OR (?4 AND EXISTS(SELECT 1 FROM war_joint WHERE war_id=?5 AND faction_id IN (faction_a,faction_b) AND (?6 OR (rep_a IN (?2,?3) AND rep_b IN (?2,?3))))))")
        .bind(uid).bind(a).bind(b).bind(joining||accepting).bind(war).bind(joining).fetch_all(&mut *tx).await.map_err(db)?;
    let mut reject_cd_key = None;
    let msg = if joining {
        let attacking: bool = sqlx::query_scalar(
            "SELECT attacking FROM war_members WHERE war_id=?1 AND fid=?2",
        )
        .bind(war)
        .bind(fid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .unwrap_or(true);
        if attacking { "侵略参戦" } else { "防衛参戦" }
    } else {
        let other = b;
        match action {
            WarAction::Propose | WarAction::ProposeTo { .. } | WarAction::Convene { .. } => {
                if let Some(remain) = remaining_cooldown_secs(
                    &state.campaign_ceasefire_reject_cooldown,
                    &(war, fid, other),
                    crate::state::CEASEFIRE_REJECT_COOLDOWN_SECS,
                ) {
                    return Err(api_err(
                        StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "一括停戦が拒否された直後のため、あと{}は再提案できません",
                            format_cooldown_remaining(remain)
                        ),
                    ));
                }
                if let Some(remain) = remaining_cooldown_secs(
                    &state.campaign_ceasefire_cancel_cooldown,
                    &(war, fid, other),
                    crate::state::CEASEFIRE_CANCEL_COOLDOWN_SECS,
                ) {
                    return Err(api_err(
                        StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "一括停戦を取り下げた直後のため、あと{}は再提案できません",
                            format_cooldown_remaining(remain)
                        ),
                    ));
                }
                let (expiry, effective) = super::diplomacy::proposal_window(
                    &mut tx, state, season, war, fid, other,
                ).await?;
                let raw = if let WarAction::Convene { ref demands, terms_display_version, .. } = action {
                    conference::assemble(&mut tx, season, war, fid, other, demands, terms_display_version).await?
                } else if let Some((owner, inputs)) = prepared {
                    if owner != fid { return Err(stale()); }
                    let tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1")
                        .fetch_one(&mut *tx).await.map_err(db)?;
                    let terms = super::diplomacy::finish_terms(state, &mut tx, season, effective - tick, inputs, war).await?;
                    crate::db::ceasefire_terms::serialize_terms(&terms)
                        .map_err(|e| api_internal_err("一括停戦条件の保存失敗", e))?
                } else { "[]".into() };
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick,terms_json) VALUES(?,?,?,?,?,?)",
                )
                .bind(war)
                .bind(fid)
                .bind(other)
                .bind(expiry).bind(effective).bind(&raw)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                if res.rows_affected() == 0 {
                    return Err(stale());
                }
                if let WarAction::Convene { ref demands, .. } = action {
                    for id in demands {
                        sqlx::query("UPDATE peace_demands SET offer_id=? WHERE id=?").bind(res.last_insert_rowid()).bind(id).execute(&mut *tx).await.map_err(db)?;
                    }
                }
                if raw == "[]" { "一括停戦提案" } else { "条件付き一括停戦提案" }
            }
            WarAction::Cancel { offer_id } => {
                if sqlx::query("DELETE FROM war_offers WHERE id=? AND war_id=? AND sender=?")
                    .bind(offer_id)
                    .bind(war)
                    .bind(fid)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?
                    .rows_affected()
                    == 0
                {
                    return Err(stale());
                }
                "一括停戦取消"
            }
            WarAction::Respond { offer_id, accept, .. } => {
                if accept && crate::db::ceasefires::overlaps_other_schedule(&mut tx, season, war, fid, other).await.map_err(db)? {
                    return Err(api_err(StatusCode::CONFLICT, "対象戦線に個別停戦の発効待ちがあります"));
                }
                let required = if accept {
                    conference::verify_offer(&mut tx, season, war, fid, other, offer_id).await?
                } else { Vec::new() };
                let (effective, raw, expires): (i64, String, i64) = sqlx::query_as(
                    "DELETE FROM war_offers WHERE id=? AND war_id=? AND sender=? AND recipient=? AND expires_tick>(SELECT ticks FROM membership_clock) RETURNING effective_tick,terms_json,expires_tick")
                    .bind(offer_id).bind(war).bind(other).bind(fid).fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(stale)?;
                if accept {
                    // 同じ提案ID・戦役・代表組・期限・条件の完全一致時だけ事前評価を使う。
                    match acceptance {
                        Some((from,to,original,expiry,due,evaluation))
                            if (from,to,expiry,due)==(other,fid,expires,effective) && original==raw => {
                            super::diplomacy::validate_joint_acceptance(
                                state, &mut tx, season, war, effective, evaluation,
                            ).await?;
                        }
                        None if raw == "[]" => {}
                        _ => return Err(api_err(StatusCode::CONFLICT, "一括停戦の条件を再確認してください")),
                    }
                    sqlx::query("DELETE FROM war_offers WHERE war_id=? AND sender=? AND recipient=?").bind(war).bind(fid).bind(other).execute(&mut *tx).await.map_err(db)?;
                    // 署名時の代表が同じでも、全署名席が失効した予約は一意制約の対象から外す。
                    // 別代表に継承された有効な予約や旧形式の予約は上書きしない。
                    sqlx::query("DELETE FROM ceasefire_schedules AS s
                        WHERE s.season_id=?1 AND s.war_id=?2
                          AND min(sender,recipient)=min(?3,?4) AND max(sender,recipient)=max(?3,?4)
                          AND EXISTS(SELECT 1 FROM signed_schedule_pairs p WHERE p.schedule_rowid=s.rowid)
                          AND NOT EXISTS(SELECT 1 FROM resolved_schedules r WHERE r.war_id=s.war_id
                            AND r.sender=s.sender AND r.recipient=s.recipient)")
                        .bind(season).bind(war).bind(other).bind(fid).execute(&mut *tx).await.map_err(db)?;
                    let inserted = sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick,terms_json)
                        SELECT ?1,?2,?3,?4,?5,?6 WHERE NOT EXISTS(
                          SELECT 1 FROM resolved_schedules WHERE season_id=?1 AND war_id=?2
                            AND rep1 IN (?3,?4) AND rep2 IN (?3,?4))
                        ON CONFLICT DO NOTHING")
                        .bind(season).bind(war).bind(other).bind(fid).bind(effective).bind(&raw).execute(&mut *tx).await.map_err(db)?;
                    if inserted.rows_affected() != 1 { return Err(stale()); }
                    for (a,b) in required {
                        sqlx::query("INSERT INTO peace_signatures VALUES(?,?,?)").bind(inserted.last_insert_rowid()).bind(a).bind(b).execute(&mut *tx).await.map_err(db)?;
                    }
                    "一括停戦承認（発効待ち）"
                } else {
                    reject_cd_key = Some((war, other, fid));
                    "一括停戦拒否"
                }
            }
            WarAction::Join { .. } | WarAction::RequestJoin { .. } | WarAction::Conference | WarAction::ConferenceDetail { .. } | WarAction::Demand { .. } | WarAction::Decide { .. } => unreachable!(),
        }
    };
    let should_invalidate_all = joining || matches!(action, WarAction::Respond { accept: true, .. });
    let should_send_push = !matches!(
        action,
        WarAction::Cancel { .. } | WarAction::Respond { accept: false, .. }
    );
    let cancel_cd_key = if matches!(action, WarAction::Cancel { .. }) {
        Some((war, fid, b))
    } else {
        None
    };
    let name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
        .bind(fid)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let war_title = crate::db::wars::campaign_title(&mut tx, war).await.map_err(db)?;
    let body = format!("「{war_title}」 「{name}」：{msg}");
    insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season, uid, &role.username, fid, "diplomacy", &body),
    )
    .await
    .map_err(db)?;
    let kind = if joining { "war" } else { "ceasefire" };
    let title = if matches!(action, WarAction::Propose | WarAction::ProposeTo { .. } | WarAction::Convene { .. }) { "一括停戦提案" } else { "戦況更新" };
    let notices = AppState::build_bulk_user_notifications(
        &recipients,
        kind,
        title,
        &body,
        None,
        None,
        None,
    );
    let ids = crate::db::insert_user_notifications_returning_ids_in_tx(&mut tx, season, &notices)
        .await
        .map_err(db)?;
    // action_mutex 下で確定盤面と参戦後の外交を突き合わせ、コミット後だけ公開する。
    let sync = if joining && !state.board.read().cell_encirclement.is_empty() {
        let (wars, support) = super::abandon::load_supply_diplomacy_in_tx(&mut tx, season).await.map_err(db)?;
        let support = support.unwrap_or_default();
        let mut owners = std::collections::HashSet::new();
        if let WarAction::Join { expected_immediate: Some(ref enemies), .. } = action {
            for &enemy in enemies {
                crate::db::support::include_join_owners(&mut owners, &support, fid as u16, enemy as u16);
            }
        }
        let plan = crate::board::plan_supply_after_diplomacy(
            &state.board.read(), Some(&owners), &wars, &support,
            state.current_game_rules().supply_cut_abandon_ticks > 0,
        );
        crate::db::delete_encirclement_cells_in_tx(&mut tx, season, &plan.removed).await.map_err(db)?;
        crate::db::upsert_encirclement_cells_in_tx(&mut tx, season, &plan.upserts).await.map_err(db)?;
        Some(plan)
    } else {
        None
    };
    tx.commit().await.map_err(db)?;
    if let Some(plan) = sync {
        if state.board.write().apply_supply_tick_sync_in_place(&plan) {
            state.invalidate_encirclement_cache();
        }
    }
    if let Some(key) = cancel_cd_key {
        state
            .campaign_ceasefire_cancel_cooldown
            .insert(key, std::time::Instant::now());
    }
    if let Some(key) = reject_cd_key {
        state
            .campaign_ceasefire_reject_cooldown
            .insert(key, std::time::Instant::now());
    }
    if should_invalidate_all {
        state.invalidate_factions_cache();
    } else {
        state.invalidate_diplomacy_cache();
    }
    // 停戦交渉だけでは現時点の交戦関係は変化しない。
    let event = if broken.is_empty() {
        encode_event_json(&serde_json::json!({"type":"campaign_changed","scope_changed":joining,
            "war_id":war}).to_string())
    } else {
        encode_event_json(&serde_json::json!({
            "type": "campaign_changed",
            "scope_changed": joining, "war_id":war,
            "protection_broken_faction_ids": broken,
        }).to_string())
    };
    state.broadcast_event_frame(event);
    send_campaign_notice(state, season, war, &ids, format!("campaign-{war}"), &recipients, title, body, kind, should_send_push);
    Ok(Json(serde_json::json!({"ok":true})).into_response())
}

fn send_campaign_notice(
    state: &AppState, season: i64, war: i64, ids: &[(i64, i64)],
    tag: String, recipients: &[i64], title: &str, body: String,
    kind: &str, should_send_push: bool,
) {
    for &(user_id, id) in ids {
        let event = serde_json::json!({"type":"campaign_notice","title":title,"message":body,
            "kind":kind,"push_target":should_send_push,"server_id":id,"war_id":war,
            "season_id":season,"user_id":user_id});
        state.send_event_to_users(&[user_id], encode_event_json(&event.to_string()));
    }
    if should_send_push {
        state.enqueue_push_to_users(
            recipients,
            title,
            body,
            kind,
            tag,
        );
    }
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn invitations_survive_declarer_exit_until_collective_peace() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1),(2,1,'Y',2)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id)
             VALUES(1,1,1),(1,1,2),(1,2,3),(1,2,4),(1,1,5),(1,1,6)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT faction_id,1,faction_id,faction_id,faction_id,'2026' FROM alliance_members",
            "INSERT INTO diplomacy_truces VALUES(1,1,4,1,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = crate::db::wars::declare(&mut db, 1, 1, 3, "2026").await.unwrap();
        for sql in [
            "DELETE FROM alliance_members WHERE faction_id IN (1,5)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,5)",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        use crate::db::wars::{has_invitation, join_invited};
        assert!(has_invitation(&mut *db, 1, 2, None, Some(3)).await.unwrap());
        assert!(!has_invitation(&mut *db, 2, 2, None, Some(3)).await.unwrap());
        assert!(!join_invited(&mut db, 1, war, 5, "2026").await.unwrap());
        // 全防衛国と不可侵中なら、呼び出し元がコミットしても待機行を残さない。
        sqlx::query("INSERT INTO diplomacy_truces VALUES(1,2,3,1,'2026'),(1,2,4,1,'2026')")
            .execute(&mut *db).await.unwrap();
        assert!(!join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        let waiting: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=2")
            .bind(war).fetch_one(&mut *db).await.unwrap();
        assert_eq!(waiting, 0);
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=2")
            .execute(&mut *db).await.unwrap();
        assert!(join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        assert!(!join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        crate::db::ceasefires::end_joint(&mut db, 1, war, 0, "2026").await.unwrap();
        sqlx::query("DELETE FROM diplomacy_truces").execute(&mut *db).await.unwrap();
        assert!(crate::db::wars::resume(&mut db, 1, 4, 1).await.unwrap());
        assert!(!join_invited(&mut db, 1, war, 6, "2026").await.unwrap());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM diplomacy_wars WHERE faction_a=1")
            .fetch_one(&mut *db).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn alliance_war_truce_defense_optional_join_and_leave() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for id in 1..=5 {
            sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,protection_remaining_ticks)
                VALUES(?1,1,?1,?1,?1,'2026',5)").bind(id).execute(&mut *db).await.unwrap();
            sqlx::query(
                "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,?,?)",
            )
            .bind(if id < 3 { 1 } else { 2 })
            .bind(id)
            .execute(&mut *db)
            .await
            .unwrap();
        }
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1),(2,1,'Y',2)",
            "INSERT INTO diplomacy_truces VALUES(1,1,4,2,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = crate::db::wars::declare(&mut db, 1, 1, 3, "2026")
            .await
            .unwrap();
        let count = "SELECT count(*) FROM diplomacy_wars";
        assert_eq!(
            sqlx::query_scalar::<_, i64>(count)
                .fetch_one(&mut *db)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT protection_remaining_ticks FROM factions ORDER BY id"
            )
            .fetch_all(&mut *db)
            .await
            .unwrap(),
            [0, 5, 0, 5, 0]
        );
        drop(db);
        use crate::db::support::{for_action, load};
        let snapshot = load(&pool, 1, &Default::default()).await.unwrap();
        assert!(for_action(&pool, 1, 1, 0).await.unwrap().unwrap().contains(&2));
        assert!(for_action(&pool, 1, 1, 3).await.unwrap().is_none());
        assert!(for_action(&pool, 1, 4, 1).await.unwrap().is_none());
        assert!(snapshot[&(1,0)].contains(&2));
        assert!(!snapshot.contains_key(&(1,3)));
        assert!(!snapshot[&(3,1)].contains(&4));
        let mut db=pool.acquire().await.unwrap();
        sqlx::query("DELETE FROM diplomacy_truces")
            .execute(&mut *db)
            .await
            .unwrap();
        assert!(crate::db::wars::resume(&mut db, 1, 1, 4).await.unwrap());
        let resumed_at: String = sqlx::query_scalar(
            "SELECT started_at FROM diplomacy_wars WHERE faction_a=1 AND faction_b=4",
        ).fetch_one(&mut *db).await.unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(&resumed_at).is_ok());
        assert!(crate::db::wars::join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        drop(db);
        let live = for_action(&pool, 1, 1, 3).await.unwrap().unwrap();
        assert!(live.contains(&2));
        let snapshot = load(&pool, 1, &Default::default()).await.unwrap();
        assert_eq!(live.len(), snapshot[&(1, 3)].len());
        let mut db=pool.acquire().await.unwrap();
        sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=2")
            .execute(&mut *db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=2")
            .execute(&mut *db)
            .await
            .unwrap();
        crate::db::ceasefires::end_joint(&mut db, 1, war, 10, "2026").await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM diplomacy_wars WHERE faction_a=2")
                .fetch_one(&mut *db)
                .await
                .unwrap(),
            3
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM diplomacy_truces")
                .fetch_one(&mut *db)
                .await
                .unwrap(),
            3
        );
        drop(db);
        let groups = crate::db::wars::list(&pool, 1).await.unwrap();
        assert_eq!(groups[0]["members"][0]["captured"], 6);
        sqlx::query("DELETE FROM diplomacy_wars")
            .execute(&pool)
            .await
            .unwrap();
        assert!(crate::db::wars::list(&pool, 1).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn resume_preserves_joint_offer_for_non_joint_pair_and_invalidates_for_joint_pair() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for id in 1..=4i64 {
            sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES(?,1,?,?,?,?)")
                .bind(id).bind(format!("F{id}")).bind(id).bind(id).bind("2026")
                .execute(&mut *db).await.unwrap();
            sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES(1,?,?,0)")
                .bind(if id <= 2 { 1 } else { 2 }).bind(id)
                .execute(&mut *db).await.unwrap();
        }
        sqlx::query("INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'AX',1),(2,1,'AY',2)")
            .execute(&mut *db).await.unwrap();
        // (1,4) と (2,4) に停戦を設定して開戦＋任意参戦 -> 両ペアが war_wait に入る
        sqlx::query("INSERT INTO diplomacy_truces VALUES(1,1,4,2,'2026'),(1,2,4,2,'2026')")
            .execute(&mut *db).await.unwrap();
        let war = crate::db::wars::declare(&mut db, 1, 1, 3, "2026").await.unwrap();
        assert!(crate::db::wars::join_invited(&mut db, 1, war, 2, "2026").await.unwrap());

        // 2 が同盟 AX から離脱 -> (2,4) は現同盟同士の一括停戦 (war_joint) の対象外になる
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=2")
            .execute(&mut *db).await.unwrap();

        // 現同盟同士 (代表 1 -> 3) の一括停戦提案を登録
        sqlx::query("INSERT INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(?,1,3,100,100)")
            .bind(war).execute(&mut *db).await.unwrap();

        // 1) 一括停戦対象外の個別交戦 (2,4) が停戦満了で再開しても、現同盟同士の提案 (1->3) は保持される
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=2 AND faction_b=4")
            .execute(&mut *db).await.unwrap();
        assert!(crate::db::wars::resume(&mut db, 1, 2, 4).await.unwrap());
        let offers_after_individual: i64 = sqlx::query_scalar("SELECT count(*) FROM war_offers WHERE war_id=?")
            .bind(war).fetch_one(&mut *db).await.unwrap();
        assert_eq!(offers_after_individual, 1);

        // 2) 一括停戦対象である現同盟ペア (1,4) が停戦満了で再開した場合は、対象が変わるため提案 (1->3) は失効する
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=1 AND faction_b=4")
            .execute(&mut *db).await.unwrap();
        assert!(crate::db::wars::resume(&mut db, 1, 1, 4).await.unwrap());
        let offers_after_joint: i64 = sqlx::query_scalar("SELECT count(*) FROM war_offers WHERE war_id=?")
            .bind(war).fetch_one(&mut *db).await.unwrap();
        assert_eq!(offers_after_joint, 0);
    }

    /// 課題1: 単独Aが同盟B・C・DのBに開戦し、Cは不可侵満了待ち、Dは開戦後に脱退。
    /// 一括停戦発効でA-Bが終了してもA-D個別戦に引きずられずA-C待機が削除され、
    /// Cの不可侵満了後もA-Cが交戦せず保護解除も通知も発生しないことを検証。
    #[tokio::test]
    async fn ceasefire_end_joint_deletes_war_wait_for_joint_pair_and_preserves_exited_defender() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'DEF',1)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,protection_remaining_ticks) VALUES
             (1,1,'A',1,1,'2026',0),
             (2,1,'B',2,2,'2026',0),
             (3,1,'C',3,3,'2026',5),
             (4,1,'D',4,4,'2026',0)",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,2),(1,1,3),(1,1,4)",
            "INSERT INTO diplomacy_truces VALUES(1,1,3,3,'2026')",
            "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES
             (1,'u1','h',10,1,'2026'),(2,'u2','h',10,2,'2026'),(3,'u3','h',10,3,'2026'),(4,'u4','h',10,4,'2026')",
            "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'2026'),(2,2,'2026'),(3,3,'2026'),(4,4,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        sqlx::query("INSERT INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(?,1,2,0,10)")
            .bind(war).execute(&mut *db).await.unwrap();
        drop(db);
        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        let expired = crate::db::ceasefires::advance(&mut tx, 1, crate::board::GameRulesConfig::default())
            .await.unwrap();
        assert_eq!(expired[0].body, "A対DEF戦争・一括停戦提案の自動失効");
        tx.commit().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        // D が開戦後に同盟を脱退 -> A-D は個別戦として残る
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=4")
            .execute(&mut *db).await.unwrap();
        // 発効予約をセット（tick=10 で発効）
        sqlx::query("UPDATE membership_clock SET ticks=10 WHERE id=1")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES(1,?,1,2,10)")
            .bind(war).execute(&mut *db).await.unwrap();
        drop(db);

        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        let notices = crate::db::ceasefires::advance(&mut tx, 1, crate::board::GameRulesConfig::default())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "一括停戦発効");

        let mut db = pool.acquire().await.unwrap();
        // A-C の自動参戦待ちは同一TXで削除済み
        let wait_ac: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM war_wait WHERE war_id=? AND attacker=1 AND defender=3",
        )
        .bind(war)
        .fetch_one(&mut *db)
        .await
        .unwrap();
        assert_eq!(wait_ac, 0);
        // 脱退国 D との個別戦 A-D は維持される
        let war_ad: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=4",
        )
        .fetch_one(&mut *db)
        .await
        .unwrap();
        assert_eq!(war_ad, 1);

        // C の不可侵が満了しても A-C は交戦せず、設立保護も解除されない
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=1 AND faction_b=3")
            .execute(&mut *db)
            .await
            .unwrap();
        assert!(!crate::db::wars::resume(&mut db, 1, 1, 3).await.unwrap());
        let war_ac: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM diplomacy_wars WHERE season_id=1 AND faction_a=1 AND faction_b=3",
        )
        .fetch_one(&mut *db)
        .await
        .unwrap();
        assert_eq!(war_ac, 0);
        let c_prot: i64 = sqlx::query_scalar("SELECT protection_remaining_ticks FROM factions WHERE id=3")
            .fetch_one(&mut *db)
            .await
            .unwrap();
        assert_eq!(c_prot, 5);
    }

    /// 課題4: 一括停戦発効の宛先に、未参戦の現盟主と実交戦勢力が重複なく各1件含まれ、
    /// 離脱済みの旧代表と無関係な勢力は0件であることを検証。
    #[tokio::test]
    async fn ceasefire_advance_notifies_unjoined_current_representatives_once() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'ATK',1),(2,1,'DEF',2)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES
             (1,1,'A_old_rep',1,1,'2026'),
             (2,1,'A_joined',2,2,'2026'),
             (3,1,'A_new_unjoined_rep',3,3,'2026'),
             (4,1,'D_rep',4,4,'2026'),
             (5,1,'Bystander',5,5,'2026')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id,designated) VALUES
             (1,1,1,1),(1,1,2,0),(1,1,3,0),(1,2,4,1)",
            "INSERT INTO users(id,username,password_hash,ap,faction_id,created_at) VALUES
             (1,'u1','h',10,1,'2026'),(2,'u2','h',10,2,'2026'),(3,'u3','h',10,3,'2026'),(4,'u4','h',10,4,'2026'),(5,'u5','h',10,5,'2026')",
            "INSERT INTO faction_members(faction_id,user_id,joined_at) VALUES(1,1,'2026'),(2,2,'2026'),(3,3,'2026'),(4,4,'2026'),(5,5,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let war = crate::db::wars::declare(&mut db, 1, 1, 4, "2026").await.unwrap();
        // A_joined(2) だけ参戦させる
        assert!(crate::db::wars::join_invited(&mut db, 1, war, 2, "2026").await.unwrap());
        // 旧代表 A_old_rep(1) が同盟を離脱し、未参戦の A_new_unjoined_rep(3) を現盟主に指定
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=1")
            .execute(&mut *db).await.unwrap();
        sqlx::query("UPDATE alliance_members SET designated=1 WHERE faction_id=3")
            .execute(&mut *db).await.unwrap();
        sqlx::query("UPDATE membership_clock SET ticks=10 WHERE id=1")
            .execute(&mut *db).await.unwrap();
        sqlx::query("INSERT INTO ceasefire_schedules(season_id,war_id,sender,recipient,effective_tick) VALUES(1,?,3,4,10)")
            .bind(war).execute(&mut *db).await.unwrap();
        drop(db);

        let mut tx = crate::db::begin_immediate(&pool).await.unwrap();
        let notices = crate::db::ceasefires::advance(&mut tx, 1, crate::board::GameRulesConfig::default())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(notices.len(), 1);
        let mut users = notices[0].users.clone();
        users.sort_unstable();
        // 2(実参加), 3(未参戦の現盟主), 4(防衛側代表) に各1件。1(離脱済み旧代表)と5(無関係)は0件。
        assert_eq!(users, vec![2, 3, 4]);
    }

    #[tokio::test]
    async fn campaign_start_preserves_declaration_timestamp() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
                     VALUES(2,1,'A',2,2,'2026'),(3,1,'B',3,3,'2026')")
            .execute(&mut *db).await.unwrap();
        let now = "2026-12-26T13:45:12.123456789Z";
        crate::db::wars::declare(&mut db, 1, 2, 3, now).await.unwrap();
        let list = crate::db::wars::list(&mut *db, 1).await.unwrap();
        assert_eq!(list[0]["started_at"], now);
    }

    /// 課題6: wars::list が開戦時保存名 (name) を保持しつつ、生存勢力は現名称 (current_name)、
    /// 滅亡済み勢力は保存名へフォールバックすることを検証。
    #[tokio::test]
    async fn wars_list_uses_current_name_for_alive_and_saved_name_for_extinct() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'ATK',1),(2,1,'DEF',2)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES
             (1,1,'AlphaOld',1,1,'2026'),
             (2,1,'Beta',2,2,'2026'),
             (3,1,'Gamma',3,3,'2026')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,2,2),(1,2,3)",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let _war = crate::db::wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        // Alpha(1) が AlphaNew に改名し、別勢力 Beta(2) が旧名 AlphaOld に改名。Gamma(3) は滅亡。
        sqlx::query("UPDATE factions SET name='AlphaNew' WHERE id=1")
            .execute(&mut *db).await.unwrap();
        sqlx::query("UPDATE factions SET name='AlphaOld' WHERE id=2")
            .execute(&mut *db).await.unwrap();
        sqlx::query("DELETE FROM factions WHERE id=3")
            .execute(&mut *db).await.unwrap();
        drop(db);

        let list = crate::db::wars::list(&pool, 1).await.unwrap();
        assert_eq!(list.len(), 1);
        let members = list[0]["members"].as_array().unwrap();
        let find = |id: i64| members.iter().find(|m| m["id"].as_i64() == Some(id)).unwrap();
        assert_eq!(find(1)["name"].as_str(), Some("AlphaOld"));
        assert_eq!(find(1)["current_name"].as_str(), Some("AlphaNew"));
        assert_eq!(find(2)["name"].as_str(), Some("Beta"));
        assert_eq!(find(2)["current_name"].as_str(), Some("AlphaOld"));
        assert_eq!(find(3)["name"].as_str(), Some("Gamma"));
        assert_eq!(find(3)["current_name"].as_str(), Some("Gamma"));
    }

    /// 課題2: preview_declare_opponents / preview_join_opponents が新加盟・停戦発効で
    /// compute_war_scope_version を変化させることを検証。
    #[tokio::test]
    async fn war_scope_version_changes_on_ally_join_and_truce_expiry() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'ATK',1),(2,1,'DEF',2)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at) VALUES
             (1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026'),(4,1,'D',4,4,'2026')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,2,2),(1,2,3)",
            "INSERT INTO diplomacy_truces VALUES(1,1,3,2,'2026')",
        ] {
            sqlx::query(sql).execute(&mut *db).await.unwrap();
        }
        let (imm1, wait1) = crate::db::wars::preview_declare_opponents(&mut db, 1, 1, 2).await.unwrap();
        assert_eq!(imm1, vec![2]);
        assert_eq!(wait1, vec![3]);
        let v1 = crate::db::wars::compute_war_scope_version(&imm1, &wait1);
        // 対照: 同じ集合・別順でも版は同一
        assert_eq!(v1, crate::db::wars::compute_war_scope_version(&[2], &[3]));
        // 防衛同盟へ新勢力 D(4) が加盟すると版が変わる
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,2,4)")
            .execute(&mut *db).await.unwrap();
        let (imm2, wait2) = crate::db::wars::preview_declare_opponents(&mut db, 1, 1, 2).await.unwrap();
        assert_eq!(imm2, vec![2, 4]);
        assert_eq!(wait2, vec![3]);
        assert_ne!(v1, crate::db::wars::compute_war_scope_version(&imm2, &wait2));
        // 不可侵満了（wait -> imm）でも版が変わる
        sqlx::query("DELETE FROM diplomacy_truces WHERE faction_a=1 AND faction_b=3")
            .execute(&mut *db).await.unwrap();
        let (imm3, wait3) = crate::db::wars::preview_declare_opponents(&mut db, 1, 1, 2).await.unwrap();
        assert_eq!(imm3, vec![2, 3, 4]);
        assert!(wait3.is_empty());
        assert_ne!(
            crate::db::wars::compute_war_scope_version(&imm2, &wait2),
            crate::db::wars::compute_war_scope_version(&imm3, &wait3)
        );
    }
}

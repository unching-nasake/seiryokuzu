use super::*;
use serde_json::{json, Value};

// action_mutex 保持下で旧資格と変更後の資格を比較し、経過のある成分だけ再照合する。
pub(super) async fn support_before_exit(
    state: &AppState, tx: &mut sqlx::SqliteConnection, season: i64, departing: &[i64],
) -> Result<Option<crate::db::support::Support>, sqlx::Error> {
    if state.board.read().cell_encirclement.is_empty() { return Ok(None); }
    let ids: Vec<_> = departing.iter().filter_map(|&id| u16::try_from(id).ok()).collect();
    if ids.is_empty() { return Ok(None); }
    let fighting: bool = sqlx::query_scalar(
        "WITH ids AS (SELECT value FROM json_each(?2))
         SELECT EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id=?1
            AND (faction_a IN ids OR faction_b IN ids))",
    ).bind(season).bind(json!(ids).to_string()).fetch_one(&mut *tx).await?;
    if !fighting { return Ok(None); }
    // 脱退者の交戦側だけを比較する。平時の空き地支援は包囲に影響しない。
    let mut before = crate::db::support::load_scoped_in_tx(tx, season, &Default::default(), Some(&ids)).await?;
    before.retain(|&(actor, enemy), _| enemy != 0 && ids.contains(&actor));
    Ok((!before.is_empty()).then_some(before))
}

pub(super) async fn sync_after_exit(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, season: i64,
    before: Option<crate::db::support::Support>, new_war: Option<i64>, supply_cut_enabled: bool,
) -> Result<Option<crate::board::SupplyTickSyncPlan>, sqlx::Error> {
    if state.board.read().cell_encirclement.is_empty() { return Ok(None); }
    let before = before.unwrap_or_default();
    // 独立戦争で新たに交戦する双方も、旧共同参戦の有無にかかわらず再判定する。
    let mut owners = std::collections::HashSet::new();
    if let Some(war) = new_war {
        for (a, b) in sqlx::query_as::<_, (u16, u16)>(
            "SELECT faction_a,faction_b FROM diplomacy_wars WHERE season_id=? AND war_id=?",
        ).bind(season).bind(war).fetch_all(&mut **tx).await? {
            owners.extend([a, b]);
        }
    }
    // 脱退で変わり得るのは本人・同じ敵と交戦する旧支援相手・共同包囲される敵。
    let mut possible = owners.clone();
    for (&(actor, enemy), group) in &before {
        possible.extend([actor, enemy]);
        possible.extend(group.iter().copied());
    }
    // 対象がなければ経過の所有者索引も構築しない。
    if possible.is_empty() { return Ok(None); }
    {
        let b = state.board.read();
        let index = b.cell_encirclement.by_owner();
        possible.retain(|fid| index.contains_key(fid));
    }
    if possible.is_empty() { return Ok(None); }
    let mut scope = possible.clone();
    scope.extend(before.keys().map(|p| p.0));
    let scope: Vec<_> = scope.into_iter().collect();
    let support = crate::db::support::load_scoped_in_tx(tx, season, &Default::default(), Some(&scope)).await?;
    for (&pair, allies) in &before {
        let after = support.get(&pair);
        if after != Some(allies) {
            owners.extend([pair.0, pair.1]);
            owners.extend(allies.iter().copied().filter(|id| !after.is_some_and(|a| a.contains(id))));
        }
    }
    owners.retain(|id| possible.contains(id));
    if owners.is_empty() { return Ok(None); }
    let wars = sqlx::query_as::<_, (u16, u16)>(
        "WITH ids AS (SELECT value FROM json_each(?2))
         SELECT faction_a,faction_b FROM diplomacy_wars WHERE season_id=?1
         AND (faction_a IN ids OR faction_b IN ids)",
    ).bind(season).bind(json!(owners).to_string()).fetch_all(&mut **tx).await?.into_iter().collect();
    let plan = crate::board::plan_supply_after_diplomacy(
        &state.board.read(), Some(&owners), &wars, &support, supply_cut_enabled,
    );
    crate::db::delete_encirclement_cells_in_tx(tx, season, &plan.removed).await?;
    crate::db::upsert_encirclement_cells_in_tx(tx, season, &plan.upserts).await?;
    Ok(Some(plan))
}

pub(super) async fn list<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, String, i64, i64, i64)>(
        "SELECT a.id,a.name,a.color_id,m.faction_id,m.id FROM alliances a
         JOIN live_alliance_members m ON a.id=m.alliance_id AND m.season_id=a.season_id
         WHERE a.season_id=? ORDER BY a.id,m.designated DESC,m.id",
    )
    .bind(season)
    .fetch_all(exec)
    .await?;
    let mut result: Vec<Value> = vec![];
    let mut last = None;
    for (id, name, color, fid, seat_id) in rows {
        if last != Some(id) {
            result.push(json!({"id":id,"name":name,"color_id":color,"members":[],"member_seats":[]}));
            last = Some(id);
        }
        let entry = result.last_mut().unwrap();
        entry["members"].as_array_mut().unwrap().push(json!(fid));
        entry["member_seats"].as_array_mut().unwrap().push(json!(seat_id));
    }
    Ok(result)
}

/// 招待の閲覧範囲は公開キャッシュに依存させず、所属・再加盟待機と同じ読み取りで確定する。
pub(super) async fn caller_alliance_data<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season: i64,
    uid: i64,
) -> Result<(i64, i64, Vec<Value>), sqlx::Error> {
    // 宛先勢力と送信同盟の索引をそれぞれ使えるよう、招待IDを UNION で集める。
    let rows = sqlx::query_as::<_, (i64, i64, Option<i64>, Option<i64>, Option<i64>)>(
        "WITH caller AS MATERIALIZED (
             SELECT f.id AS fid, COALESCE(max(c.remaining_ticks,c.ban_ticks), 0) AS remaining, m.alliance_id AS aid
             FROM users u
             JOIN factions f ON f.id = u.faction_id AND f.season_id = ?1
             LEFT JOIN alliance_members m ON m.season_id = f.season_id AND m.faction_id = f.id
             LEFT JOIN alliance_cooldowns c ON c.season_id = f.season_id AND c.faction_id = f.id
             WHERE u.id = ?2
         ), visible AS (
             SELECT id FROM alliance_invites WHERE season_id = ?1 AND faction_id = (SELECT fid FROM caller)
             UNION
             SELECT id FROM alliance_invites WHERE alliance_id = (SELECT aid FROM caller)
         )
         SELECT fid, remaining, i.id, i.alliance_id, i.faction_id
         FROM caller LEFT JOIN visible v ON TRUE LEFT JOIN alliance_invites i ON i.id = v.id AND i.season_id = ?1
         ORDER BY i.id",
    ).bind(season).bind(uid).fetch_all(pool).await?;
    let Some(&(fid, remaining, ..)) = rows.first() else {
        return Ok((0, 0, Vec::new()));
    };
    let invites = rows.into_iter().filter_map(|(_, _, id, alliance, target)| {
        Some(json!({"id": id?, "alliance_id": alliance?, "faction_id": target?}))
    }).collect();
    Ok((fid, remaining, invites))
}

pub(super) async fn visible_requests(
    db: &mut sqlx::SqliteConnection, season: i64, fid: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    if fid <= 0 { return Ok(vec![]); }
    let rows = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT id,alliance_id,faction_id FROM alliance_requests
         WHERE season_id=?1 AND (faction_id=?2 OR alliance_id IN (
            SELECT m.alliance_id FROM alliance_members m
            JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
            WHERE m.season_id=?1 AND m.faction_id=?2
            AND m.id=(SELECT m2.id FROM alliance_members m2
                      JOIN factions f2 ON f2.season_id=m2.season_id AND f2.id=m2.faction_id AND f2.is_extinct=0
                      WHERE m2.alliance_id=m.alliance_id AND m2.season_id=?1
                      ORDER BY m2.designated DESC,m2.id LIMIT 1))) ORDER BY id")
        .bind(season).bind(fid).fetch_all(db).await?;
    Ok(rows.into_iter().map(|(id, aid, applicant)| {
        json!({"id":id,"alliance_id":aid,"faction_id":applicant})
    }).collect())
}

async fn request_leader(db: &mut sqlx::SqliteConnection, season: i64, aid: i64) -> Result<Option<i64>, Response> {
    sqlx::query_scalar(
        "SELECT m.faction_id FROM alliance_members m
         JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
         WHERE m.alliance_id=? AND m.season_id=? ORDER BY m.designated DESC,m.id LIMIT 1")
        .bind(aid).bind(season).fetch_optional(db).await
        .map_err(|e| api_internal_err("盟主の取得失敗", e))
}

async fn ensure_not_protectorate(
    tx: &mut sqlx::SqliteConnection, season: i64, fid: i64,
) -> Result<(), Response> {
    let db_err = |e| api_internal_err("保護国状態の確認失敗", e);
    let is_protectorate: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM protectorates p
            JOIN factions fs ON fs.season_id=p.season_id AND fs.id=p.suzerain_faction_id AND fs.is_extinct=0
            JOIN factions fp ON fp.season_id=p.season_id AND fp.id=p.protectorate_faction_id AND fp.is_extinct=0
            WHERE p.season_id=?1 AND p.protectorate_faction_id=?2
        )",
    )
    .bind(season)
    .bind(fid)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_protectorate {
        return Err(api_err(
            StatusCode::CONFLICT,
            "保護国となっている勢力は同盟に加盟できません",
        ));
    }
    Ok(())
}

async fn check_alliance_war_conflict(
    tx: &mut sqlx::SqliteConnection,
    season: i64,
    alliance_id: i64,
    fid: i64,
    direct_msg: &'static str,
) -> Result<(), Response> {
    let db_err = |e| api_internal_err("加盟条件の確認失敗", e);
    let enemy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM alliance_members m
         JOIN factions mf ON mf.season_id=m.season_id AND mf.id=m.faction_id AND mf.is_extinct=0
         JOIN diplomacy_wars w ON w.season_id=m.season_id
           AND w.faction_a=min(?2,m.faction_id) AND w.faction_b=max(?2,m.faction_id)
         WHERE m.season_id=?1 AND m.alliance_id=?3)",
    )
    .bind(season)
    .bind(fid)
    .bind(alliance_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if enemy {
        return Err(api_err(StatusCode::CONFLICT, direct_msg));
    }
    // 宗主国が加盟する際に自国の保護国と同盟員が交戦中、または既存同盟員の保護国と加盟希望国が交戦中なら拒否
    let prot_enemy: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM alliance_members m
            JOIN factions mf ON mf.season_id=m.season_id AND mf.id=m.faction_id AND mf.is_extinct=0
            JOIN protectorates p ON p.season_id = m.season_id AND p.suzerain_faction_id = ?3
            JOIN diplomacy_wars w ON w.season_id = m.season_id
              AND w.faction_a = min(p.protectorate_faction_id, m.faction_id)
              AND w.faction_b = max(p.protectorate_faction_id, m.faction_id)
            WHERE m.season_id = ?1 AND m.alliance_id = ?2
        ) OR EXISTS(
            SELECT 1 FROM alliance_members m
            JOIN factions mf ON mf.season_id=m.season_id AND mf.id=m.faction_id AND mf.is_extinct=0
            JOIN protectorates p ON p.season_id = m.season_id AND p.suzerain_faction_id = m.faction_id
            JOIN diplomacy_wars w ON w.season_id = m.season_id
              AND w.faction_a = min(p.protectorate_faction_id, ?3)
              AND w.faction_b = max(p.protectorate_faction_id, ?3)
            WHERE m.season_id = ?1 AND m.alliance_id = ?2
        )",
    )
    .bind(season)
    .bind(alliance_id)
    .bind(fid)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if prot_enemy {
        return Err(api_err(
            StatusCode::CONFLICT,
            "保護国と交戦中の勢力が関係する同盟には参加できません",
        ));
    }
    Ok(())
}

async fn check_join(
    tx: &mut sqlx::SqliteConnection, season: i64, id: i64, fid: i64, limit: u16, founding: bool,
) -> Result<Option<i64>, Response> {
    let db_err = |e| api_internal_err("加盟条件の確認失敗", e);
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factions WHERE season_id=?1 AND id=?2 AND is_extinct=0)
         AND EXISTS(SELECT 1 FROM alliances WHERE season_id=?1 AND id=?3)
         AND NOT EXISTS(SELECT 1 FROM alliance_members WHERE season_id=?1 AND faction_id=?2)")
        .bind(season).bind(fid).bind(id).fetch_one(&mut *tx).await.map_err(db_err)?;
    let leader = if founding { None } else { request_leader(tx, season, id).await? };
    if !valid || (!founding && leader.is_none()) {
        return Err(api_err(StatusCode::CONFLICT, "勢力または同盟の状態が変わりました"));
    }
    ensure_not_protectorate(tx, season, fid).await?;
    let ticks: Option<i64> = sqlx::query_scalar(
        "SELECT max(remaining_ticks,ban_ticks) FROM alliance_cooldowns WHERE season_id=? AND faction_id=? AND max(remaining_ticks,ban_ticks)>0")
        .bind(season).bind(fid).fetch_optional(&mut *tx).await.map_err(db_err)?;
    if let Some(ticks) = ticks {
        return Err(api_err(StatusCode::CONFLICT, format!("同盟の設立・加盟まであと{ticks} Tickです")));
    }
    check_capacity(tx, season, id, limit).await?;
    check_alliance_war_conflict(
        tx,
        season,
        id,
        fid,
        "交戦相手が加盟している同盟には参加できません",
    )
    .await?;
    Ok(leader)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AllianceAction {
    Create { name: String, color_id: u8 },
    Update {
        alliance_id: i64,
        name: Option<String>,
        color_id: Option<u8>,
        expected_name: Option<String>,
        expected_color_id: Option<u8>,
    },
    Transfer {
        alliance_id: i64,
        faction_id: i64,
        #[serde(default)]
        expected_member_id: Option<i64>,
        #[serde(default)]
        expected_target_member_id: Option<i64>,
    },
    Invite { alliance_id: i64, faction_id: i64 },
    Respond { invite_id: i64, accept: bool },
    Apply { alliance_id: i64 },
    Review { request_id: i64, approve: bool },
    Withdraw { request_id: i64 },
    Cancel { invite_id: i64 },
    Leave {
        alliance_id: i64,
        #[serde(default)]
        expected_member_id: Option<i64>,
    },
    Remove {
        alliance_id: i64,
        faction_id: i64,
        #[serde(default)]
        expected_member_id: Option<i64>,
        #[serde(default)]
        expected_target_member_id: Option<i64>,
    },
    Disband { alliance_id: i64, expected_member_id: Option<i64> },
}

pub async fn change_alliance(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(action): Json<AllianceAction>,
) -> Response {
    let initial_board = (state.current_season_id(), state.map_generation.load(Ordering::Acquire));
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

async fn check_capacity(db: &mut sqlx::SqliteConnection, season: i64, id: i64, limit: u16) -> Result<(), Response> {
    if limit > 0 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM alliance_members m
             JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
             WHERE m.season_id=? AND m.alliance_id=?",
        )
        .bind(season)
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(|e| api_internal_err("加盟数取得失敗", e))?;
        if count >= i64::from(limit) {
            return Err(api_err(StatusCode::CONFLICT, format!("同盟の加盟上限（{limit}勢力）に達しています")));
        }
    }
    Ok(())
}

async fn change(state: &AppState, headers: &HeaderMap, uid: i64, action: AllianceAction, initial_board: (i64, u64)) -> Result<Response, Response> {
    let _guard = state.action_mutex.lock().await;
    ensure_active_phase(state.current_phase(), "同盟操作")?;
    let season = state.current_season_id();
    let db_err = |e| api_internal_err("同盟操作失敗", e);
    let conflict = || {
        api_err(
            StatusCode::CONFLICT,
            "同盟の状態が変わったか、対象が無効です",
        )
    };
    let mut tx = crate::db::begin_immediate(&state.pool)
        .await
        .map_err(db_err)?;
    verify_write_session(&mut tx, headers, uid).await?;
    ensure_active_phase(state.current_phase(), "同盟操作")?;
    let request_action = matches!(action, AllianceAction::Apply { .. }
        | AllianceAction::Review { .. } | AllianceAction::Withdraw { .. });
    // 旧クライアントの招待操作は世代ヘッダーなしでも受け付ける。
    if initial_board != (state.current_season_id(), state.map_generation.load(Ordering::Acquire)) {
        return Err(conflict());
    }
    if request_action || headers.contains_key("x-alliance-generation") {
        let generation = state.current_entity_generation_in_executor(&mut *tx).await.map_err(db_err)?;
        if headers.get("x-alliance-generation").and_then(|h| h.to_str().ok()) != Some(generation.as_str()) {
            return Err(api_err(StatusCode::CONFLICT, "盤面が更新されました。同盟情報を再確認してください"));
        }
    }
    let role = fetch_user_faction_role_ex(&mut *tx, season, uid).await?;
    let fid = role.faction_id;
    verify_expected_session_and_faction(headers, fid)?;
    if fid <= 0 || (!role.is_leader && !role.is_vice_leader) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "勢力主・副主のみ同盟操作ができます",
        ));
    }
    let caller_alive: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM factions WHERE season_id=?1 AND id=?2 AND is_extinct=0)",
    )
    .bind(season)
    .bind(fid)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if !caller_alive {
        return Err(api_err(
            StatusCode::CONFLICT,
            "滅亡した勢力は同盟操作できません",
        ));
    }
    if !state
        .alliance_mutation_limiter
        .check_and_consume(&fid.to_string())
    {
        return Err(api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "短時間に同盟操作を連続実行しすぎています。しばらく待ってから再試行してください",
        ));
    }
    let own_seat: Option<(i64, i64)> = sqlx::query_as(
        "SELECT alliance_id, id FROM alliance_members WHERE season_id=? AND faction_id=?",
    )
    .bind(season)
    .bind(fid)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let own = own_seat.map(|(aid, _)| aid);
    let own_member_id = own_seat.map(|(_, sid)| sid);
    let leader: Option<i64> = sqlx::query_scalar(
        "SELECT m.faction_id FROM alliance_members m
         JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
         WHERE m.alliance_id=? AND m.season_id=? ORDER BY m.designated DESC,m.id LIMIT 1",
    )
    .bind(own)
    .bind(season)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let seat_conflict = || {
        api_err(
            StatusCode::CONFLICT,
            "同盟の加盟状態が更新されました。最新の情報を再確認してください",
        )
    };
    let require_caller_seat = |expected: Option<i64>| {
        if expected.is_some_and(|exp| own_member_id != Some(exp)) {
            Err(seat_conflict())
        } else {
            Ok(())
        }
    };
    let require_leader = |id: i64| {
        if own != Some(id) || leader != Some(fid) {
            Err(api_err(StatusCode::FORBIDDEN, "盟主勢力のみ操作できます"))
        } else {
            Ok(())
        }
    };
    let declining = matches!(action, AllianceAction::Respond { accept: false, .. });
    let mut invitation_alliance = own;
    let mut recipient = None;
    let mut join = None;
    let mut join_member_id: Option<i64> = None;
    let mut join_notice: Option<(Vec<(i64, i64)>, String, i64)> = None;
    let mut defense_started = false;
    let mut broken = Vec::new();
    let mut before = None;
    let private = matches!(
        action,
        AllianceAction::Invite { .. }
            | AllianceAction::Respond { accept: false, .. }
            | AllianceAction::Apply { .. }
            | AllianceAction::Review { approve: false, .. }
            | AllianceAction::Withdraw { .. }
            | AllianceAction::Cancel { .. }
    );
    let scope_changed = !private && !matches!(action, AllianceAction::Update { .. });
    let invite = matches!(action, AllianceAction::Invite { .. });
    let mut notices = Vec::new();
    let mut notify_all = |users: Vec<i64>, title: &'static str, body: String| {
        if !users.is_empty() {
            notices.push((users, title, body));
        }
    };
    let rules = state.current_game_rules();
    // 自ら脱退・解散を選んだ勢力にだけ待機期間を適用する。
    if matches!(action, AllianceAction::Leave { .. } | AllianceAction::Disband { .. })
        && rules.alliance_rejoin_cooldown_ticks > 0
    {
        sqlx::query("INSERT INTO alliance_cooldowns(season_id,faction_id,remaining_ticks) VALUES(?,?,?) ON CONFLICT(season_id,faction_id) DO UPDATE SET remaining_ticks=excluded.remaining_ticks")
            .bind(season).bind(fid).bind(rules.alliance_rejoin_cooldown_ticks)
            .execute(&mut *tx).await.map_err(db_err)?;
    }
    let pair = match action {
        AllianceAction::Apply { alliance_id } => Some((alliance_id, fid)),
        AllianceAction::Invite { alliance_id, faction_id } => {
            require_leader(alliance_id)?;
            Some((alliance_id, faction_id))
        }
        _ => None,
    };
    if let Some((aid, applicant)) = pair {
        let (invited, applied): (bool, bool) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM alliance_invites WHERE season_id=?1 AND alliance_id=?2 AND faction_id=?3),
                    EXISTS(SELECT 1 FROM alliance_requests WHERE season_id=?1 AND alliance_id=?2 AND faction_id=?3)")
            .bind(season).bind(aid).bind(applicant).fetch_one(&mut *tx).await.map_err(db_err)?;
        if invited || applied {
            return Err(api_err(StatusCode::CONFLICT, if invited {
                "招待済みです。招待先の勢力が招待を承諾してください"
            } else { "申請中です。盟主勢力が加盟申請を承認してください" }));
        }
    }
    let ev_tick = i64::from(state.current_tick_number());
    let ev_now = crate::db::now_rfc3339();
    let mut is_create_join = false;
    let summary = match action {
        AllianceAction::Apply { alliance_id } => {
            let target = check_join(&mut tx, season, alliance_id, fid, rules.alliance_max_members, false)
                .await?.ok_or_else(conflict)?;
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM alliance_requests WHERE alliance_id=?")
                .bind(alliance_id).fetch_one(&mut *tx).await.map_err(db_err)?;
            if count >= 10 {
                return Err(api_err(StatusCode::TOO_MANY_REQUESTS, "この同盟の未処理の加盟申請は上限（10件）に達しています"));
            }
            let inserted = sqlx::query("INSERT OR IGNORE INTO alliance_requests(season_id,alliance_id,faction_id) VALUES(?,?,?)")
                .bind(season).bind(alliance_id).bind(fid).execute(&mut *tx).await.map_err(db_err)?;
            if inserted.rows_affected() != 1 {
                return Err(api_err(StatusCode::CONFLICT, "他の同盟への申請を先に取り下げてください"));
            }
            recipient = Some(target);
            let name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
                .bind(fid).fetch_one(&mut *tx).await.map_err(db_err)?;
            notify_all(collect_faction_member_uids_ex(&mut *tx, target).await?,
                "同盟加盟申請", format!("「{name}」から加盟申請が届きました。勢力の「同盟」で確認できます。"));
            "同盟加盟申請".into()
        }
        AllianceAction::Withdraw { request_id } => {
            if own.is_some() { return Err(conflict()); }
            let aid: i64 = sqlx::query_scalar(
                "DELETE FROM alliance_requests WHERE id=? AND season_id=? AND faction_id=? RETURNING alliance_id")
                .bind(request_id).bind(season).bind(fid).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?;
            if let Some(target) = request_leader(&mut tx, season, aid).await? {
                recipient = Some(target);
                let name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
                    .bind(fid).fetch_one(&mut *tx).await.map_err(db_err)?;
                notify_all(collect_faction_member_uids_ex(&mut *tx, target).await?,
                    "同盟加盟申請の取り下げ", format!("「{name}」が加盟申請を取り下げました。"));
            }
            "加盟申請取下".into()
        }
        AllianceAction::Review { request_id, approve } => {
            let aid = own.ok_or_else(conflict)?;
            require_leader(aid)?;
            let applicant: i64 = sqlx::query_scalar(
                "DELETE FROM alliance_requests WHERE id=? AND season_id=? AND alliance_id=? RETURNING faction_id")
                .bind(request_id).bind(season).bind(aid).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?;
            recipient = Some(applicant);
            let name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=? AND season_id=?")
                .bind(aid).bind(season).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?;
            let result = if approve { "承認" } else { "却下" };
            notify_all(collect_faction_member_uids_ex(&mut *tx, applicant).await?,
                "同盟加盟申請の結果", format!("同盟「{name}」への加盟申請が{result}されました。"));
            if approve {
                join = Some((aid, applicant));
                "加盟承認".into()
            } else {
                "加盟却下".into()
            }
        }
        AllianceAction::Update { alliance_id, name, color_id, expected_name, expected_color_id } => {
            require_leader(alliance_id)?;
            // 従来の全項目送信のみ、比較値なしでも受け付ける。
            let legacy = name.is_some() && color_id.is_some()
                && expected_name.is_none() && expected_color_id.is_none();
            if !legacy && ((name.is_none() && color_id.is_none())
                || name.is_some() != expected_name.is_some()
                || color_id.is_some() != expected_color_id.is_some()) {
                return Err(conflict());
            }
            let (current_name, current_color): (String, u8) = sqlx::query_as(
                "SELECT name,color_id FROM alliances WHERE id=? AND season_id=?")
                .bind(alliance_id).bind(season).fetch_optional(&mut *tx).await.map_err(db_err)?
                .ok_or_else(conflict)?;
            if expected_name.is_some_and(|n| n != current_name)
                || expected_color_id.is_some_and(|c| c != current_color) {
                return Err(api_err(StatusCode::CONFLICT, "編集中の項目が更新されました。最新の値を再確認してください"));
            }
            let name = name.map(|n| validate_display_name(&n, 1, state.current_faction_name_max_len(), "同盟名"))
                .transpose().map_err(|msg| api_err(StatusCode::BAD_REQUEST, msg))?;
            let changed = sqlx::query("UPDATE OR IGNORE alliances SET name=COALESCE(?,name),color_id=COALESCE(?,color_id) WHERE id=? AND season_id=?")
                .bind(&name).bind(color_id).bind(alliance_id).bind(season)
                .execute(&mut *tx).await.map_err(db_err)?;
            if changed.rows_affected() == 0 {
                return Err(api_err(StatusCode::CONFLICT, "同盟名または同盟色が重複しています"));
            }
            let name = name.unwrap_or_else(|| current_name.clone());
            let color_id = color_id.unwrap_or(current_color);
            if name != current_name {
                let payload = serde_json::json!({
                    "alliance_id": alliance_id,
                    "old_name": current_name,
                    "new_name": name,
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut *tx,
                    season,
                    ev_tick,
                    "alliance_renamed",
                    Some(fid),
                    None,
                    &payload,
                    &ev_now,
                )
                .await
                .map_err(db_err)?;
            }
            format!("同盟情報変更「{name}」（色{color_id}）")
        }
        AllianceAction::Transfer { alliance_id, faction_id, expected_member_id, expected_target_member_id } => {
            require_leader(alliance_id)?;
            require_caller_seat(expected_member_id)?;
            if faction_id == fid {
                return Err(conflict());
            }
            let target_seat: Option<(i64, i64)> = sqlx::query_as(
                "SELECT m.id, f.is_extinct FROM alliance_members m
                 JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id
                 WHERE m.season_id=?1 AND m.alliance_id=?2 AND m.faction_id=?3",
            )
            .bind(season)
            .bind(alliance_id)
            .bind(faction_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some((target_seat_id, is_extinct)) = target_seat else {
                return Err(conflict());
            };
            if expected_target_member_id.is_some_and(|exp| target_seat_id != exp) {
                return Err(seat_conflict());
            }
            if is_extinct != 0 {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "滅亡した勢力へ盟主を委譲できません",
                ));
            }
            let changed = sqlx::query("UPDATE alliance_members SET designated=1
                WHERE id=? AND alliance_id=? AND faction_id=?")
                .bind(target_seat_id).bind(alliance_id).bind(faction_id).execute(&mut *tx).await.map_err(db_err)?;
            if changed.rows_affected() == 0 {
                return Err(conflict());
            }
            sqlx::query("UPDATE alliance_members SET designated=0 WHERE alliance_id=? AND faction_id!=?")
                .bind(alliance_id).bind(faction_id).execute(&mut *tx).await.map_err(db_err)?;
            sqlx::query("DELETE FROM war_offers WHERE (sender=?1 OR recipient=?1) AND war_id IN
                (SELECT war_id FROM war_roster WHERE alliance_id=?2)")
                .bind(fid).bind(alliance_id).execute(&mut *tx).await.map_err(db_err)?;
            crate::db::wars::invalidate_peace_demands(&mut tx, alliance_id, fid).await.map_err(db_err)?;
            recipient = Some(faction_id);
            notify_all(collect_faction_member_uids_ex(&mut *tx, faction_id).await?,
                "盟主交代", "盟主の委譲により、自勢力が盟主になりました。".into());
            "盟主委譲".into()
        }
        AllianceAction::Create { name, color_id } => {
            if own.is_some() {
                return Err(conflict());
            }
            let is_protectorate: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM protectorates p
                    JOIN factions fs ON fs.season_id=p.season_id AND fs.id=p.suzerain_faction_id AND fs.is_extinct=0
                    JOIN factions fp ON fp.season_id=p.season_id AND fp.id=p.protectorate_faction_id AND fp.is_extinct=0
                    WHERE p.season_id=?1 AND p.protectorate_faction_id=?2
                )",
            )
            .bind(season)
            .bind(fid)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if is_protectorate {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "保護国となっている勢力は同盟を設立できません",
                ));
            }
            let name =
                validate_display_name(&name, 1, state.current_faction_name_max_len(), "同盟名")
                    .map_err(|msg| api_err(StatusCode::BAD_REQUEST, msg))?;
            let res = sqlx::query(
                "INSERT OR IGNORE INTO alliances(season_id,name,color_id) VALUES(?,?,?)",
            )
            .bind(season)
            .bind(&name)
            .bind(color_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            if res.rows_affected() == 0 {
                return Err(api_err(
                    StatusCode::CONFLICT,
                    "同盟名または同盟色が重複しています",
                ));
            }
            let new_alliance_id = res.last_insert_rowid();
            join = Some((new_alliance_id, fid));
            is_create_join = true;
            let payload = serde_json::json!({
                "alliance_id": new_alliance_id,
                "name": name,
                "color_id": color_id,
                "founder_id": fid,
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season,
                ev_tick,
                "alliance_formed",
                Some(fid),
                None,
                &payload,
                &ev_now,
            )
            .await
            .map_err(db_err)?;
            format!("同盟「{name}」設立")
        }
        AllianceAction::Invite {
            alliance_id,
            faction_id,
        } => {
            validate_faction_id_u16(faction_id)?;
            check_capacity(&mut tx, season, alliance_id, rules.alliance_max_members).await?;
            ensure_not_protectorate(&mut tx, season, faction_id).await?;
            let pending_invites: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM alliance_invites WHERE season_id=? AND alliance_id=?",
            )
            .bind(season)
            .bind(alliance_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if pending_invites >= 10 {
                return Err(api_err(
                    StatusCode::TOO_MANY_REQUESTS,
                    "未処理の同盟招待が上限（10件）に達しています",
                ));
            }
            check_alliance_war_conflict(
                &mut tx,
                season,
                alliance_id,
                faction_id,
                "同盟員と交戦中の勢力は招待できません",
            )
            .await?;
            let res = sqlx::query(
                "INSERT OR IGNORE INTO alliance_invites(season_id,alliance_id,faction_id)
                SELECT season_id,?,id FROM factions f WHERE season_id=? AND id=? AND is_extinct=0 AND NOT EXISTS
                (SELECT 1 FROM alliance_members WHERE season_id=f.season_id AND faction_id=f.id)",
            )
            .bind(alliance_id)
            .bind(season)
            .bind(faction_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            if res.rows_affected() == 0 {
                return Err(conflict());
            }
            recipient = Some(faction_id);
            let name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=?")
                .bind(alliance_id).fetch_one(&mut *tx).await.map_err(db_err)?;
            notify_all(collect_faction_member_uids_ex(&mut *tx, faction_id).await?,
                "同盟招待", format!("同盟「{name}」から招待が届きました。勢力の「同盟」で確認できます。"));
            "同盟招待".into()
        }
        AllianceAction::Respond { invite_id, accept } => {
            let id:i64=sqlx::query_scalar("DELETE FROM alliance_invites WHERE id=? AND season_id=? AND faction_id=? RETURNING alliance_id")
                .bind(invite_id).bind(season).bind(fid).fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(conflict)?;
            if accept {
                if own.is_some() {
                    return Err(conflict());
                }
                join = Some((id, fid));
                "同盟加盟".into()
            } else {
                invitation_alliance = Some(id);
                recipient = Some(sqlx::query_scalar(
                    "SELECT m.faction_id FROM alliance_members m
                     JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
                     WHERE m.alliance_id=? AND m.season_id=? ORDER BY m.designated DESC,m.id LIMIT 1",
                )
                .bind(id)
                .bind(season)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?
                .ok_or_else(conflict)?);
                "同盟招待辞退".into()
            }
        }
        AllianceAction::Cancel { invite_id } => {
            require_leader(own.ok_or_else(conflict)?)?;
            recipient = Some(sqlx::query_scalar(
                "DELETE FROM alliance_invites WHERE id=? AND alliance_id=? AND season_id=? RETURNING faction_id",
            )
            .bind(invite_id)
            .bind(own)
            .bind(season)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?
            .ok_or_else(conflict)?);
            "同盟招待取消".into()
        }
        AllianceAction::Leave { alliance_id, expected_member_id } => {
            if own != Some(alliance_id) {
                return Err(conflict());
            }
            require_caller_seat(expected_member_id)?;
            before = support_before_exit(state, &mut tx, season, &[fid]).await.map_err(db_err)?;
            let alliance_name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=?")
                .bind(alliance_id).fetch_optional(&mut *tx).await.map_err(db_err)?.unwrap_or_default();
            sqlx::query("DELETE FROM alliance_members WHERE id=? AND alliance_id=? AND faction_id=?")
                .bind(own_member_id.ok_or_else(conflict)?)
                .bind(alliance_id)
                .bind(fid)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            let left_payload = serde_json::json!({
                "alliance_id": alliance_id,
                "name": alliance_name,
                "faction_id": fid,
                "reason": "leave",
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season,
                ev_tick,
                "alliance_left",
                Some(fid),
                None,
                &left_payload,
                &ev_now,
            )
            .await
            .map_err(db_err)?;
            let successor: Option<i64> = sqlx::query_scalar(
                "SELECT m.faction_id FROM alliance_members m
                 JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
                 WHERE m.alliance_id=? AND m.season_id=? ORDER BY m.designated DESC,m.id LIMIT 1")
                .bind(alliance_id).bind(season).fetch_optional(&mut *tx).await.map_err(db_err)?;
            if successor.is_none() {
                // 復旧後、滅亡席の物理削除より先に最後の生存席が抜ける場合。
                sqlx::query("DELETE FROM alliance_members WHERE season_id=? AND alliance_id=?")
                    .bind(season).bind(alliance_id).execute(&mut *tx).await.map_err(db_err)?;
                let disband_payload = serde_json::json!({
                    "alliance_id": alliance_id,
                    "name": alliance_name,
                });
                crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut *tx,
                    season,
                    ev_tick,
                    "alliance_dissolved",
                    Some(fid),
                    None,
                    &disband_payload,
                    &ev_now,
                )
                .await
                .map_err(db_err)?;
            }
            let name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
                .bind(fid).fetch_one(&mut *tx).await.map_err(db_err)?;
            if let Some(next) = successor.filter(|_| leader == Some(fid)) {
                notify_all(collect_faction_member_uids_ex(&mut *tx, next).await?,
                    "盟主交代", format!("「{name}」が脱退し、自勢力が盟主になりました。"));
            }
            let users = sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id=?1 OR faction_id IN
                (SELECT m.faction_id FROM alliance_members m
                 JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
                 WHERE m.season_id=?5 AND m.alliance_id=?2 AND (?3 OR m.faction_id!=?4))")
                .bind(fid).bind(alliance_id).bind(leader != Some(fid)).bind(successor).bind(season)
                .fetch_all(&mut *tx).await.map_err(db_err)?;
            notify_all(users, "同盟脱退", format!("「{name}」が同盟から脱退しました。"));
            "同盟脱退".into()
        }
        AllianceAction::Remove {
            alliance_id,
            faction_id,
            expected_member_id,
            expected_target_member_id,
        } => {
            require_leader(alliance_id)?;
            require_caller_seat(expected_member_id)?;
            let target_seat_id: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM alliance_members WHERE season_id=? AND alliance_id=? AND faction_id=?",
            )
            .bind(season)
            .bind(alliance_id)
            .bind(faction_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some(target_seat_id) = target_seat_id else {
                return Err(conflict());
            };
            if expected_target_member_id.is_some_and(|exp| target_seat_id != exp) {
                return Err(seat_conflict());
            }
            if faction_id == fid { return Err(conflict()); }
            before = support_before_exit(state, &mut tx, season, &[faction_id]).await.map_err(db_err)?;
            let alliance_name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=?")
                .bind(alliance_id).fetch_optional(&mut *tx).await.map_err(db_err)?.unwrap_or_default();
            if sqlx::query("DELETE FROM alliance_members WHERE id=? AND alliance_id=? AND faction_id=?")
                    .bind(target_seat_id)
                    .bind(alliance_id)
                    .bind(faction_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?
                    .rows_affected()
                    == 0
            {
                return Err(conflict());
            }
            let kick_payload = serde_json::json!({
                "alliance_id": alliance_id,
                "name": alliance_name,
                "faction_id": faction_id,
                "reason": "kick",
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season,
                ev_tick,
                "alliance_left",
                Some(faction_id),
                None,
                &kick_payload,
                &ev_now,
            )
            .await
            .map_err(db_err)?;
            recipient = Some(faction_id);
            notify_all(collect_faction_member_uids_ex(&mut *tx, faction_id).await?,
                "同盟除名", "自勢力が同盟から除名されました。".into());
            "同盟除名".into()
        }
        AllianceAction::Disband { alliance_id, expected_member_id } => {
            require_leader(alliance_id)?;
            // 旧端末からの席を特定できない解散も再確認させる。
            if expected_member_id != own_member_id {
                return Err(seat_conflict());
            }
            let members = sqlx::query_scalar::<_, i64>(
                "SELECT faction_id FROM alliance_members WHERE season_id=? AND alliance_id=?")
                .bind(season).bind(alliance_id).fetch_all(&mut *tx).await.map_err(db_err)?;
            before = support_before_exit(state, &mut tx, season, &members).await.map_err(db_err)?;
            let alliance_name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=?")
                .bind(alliance_id).fetch_optional(&mut *tx).await.map_err(db_err)?.unwrap_or_default();
            let users = sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id IN
                (SELECT faction_id FROM alliance_members WHERE alliance_id=?)")
                .bind(alliance_id).fetch_all(&mut *tx).await.map_err(db_err)?;
            notify_all(users, "同盟解散", "所属していた同盟が解散しました。".into());
            sqlx::query("DELETE FROM alliance_members WHERE alliance_id=?")
                .bind(alliance_id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            let disband_payload = serde_json::json!({
                "alliance_id": alliance_id,
                "name": alliance_name,
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season,
                ev_tick,
                "alliance_dissolved",
                Some(fid),
                None,
                &disband_payload,
                &ev_now,
            )
            .await
            .map_err(db_err)?;
            "同盟解散".into()
        }
    };
    if let Some((id, joining)) = join {
        check_join(&mut tx, season, id, joining, rules.alliance_max_members, is_create_join).await?;
        let member_id: i64 = sqlx::query_scalar(
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(?,?,?) RETURNING id")
            .bind(season)
            .bind(id)
            .bind(joining)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        join_member_id = Some(member_id);
        crate::db::wars::merge_related(&mut tx, season, Some(&ev_now), Some(id))
            .await.map_err(db_err)?;
        sqlx::query("DELETE FROM alliance_invites WHERE season_id=? AND faction_id=?")
            .bind(season)
            .bind(joining)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        sqlx::query("DELETE FROM alliance_requests WHERE season_id=? AND faction_id=?")
            .bind(season).bind(joining).execute(&mut *tx).await.map_err(db_err)?;
        if !is_create_join {
            let alliance_name: String = sqlx::query_scalar("SELECT name FROM alliances WHERE id=?")
                .bind(id).fetch_optional(&mut *tx).await.map_err(db_err)?.unwrap_or_default();
            let (inserted, body) = insert_alliance_join_notices_in_tx(
                &mut tx, season, id, joining, Some(uid),
            ).await.map_err(db_err)?;
            if !inserted.is_empty() {
                join_notice = Some((inserted, body, id));
            }
            let join_payload = serde_json::json!({
                "alliance_id": id,
                "name": alliance_name,
                "faction_id": joining,
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *tx,
                season,
                ev_tick,
                "alliance_joined",
                Some(joining),
                None,
                &join_payload,
                &ev_now,
            )
            .await
            .map_err(db_err)?;
        }
    }
    if let Some((id, _)) = join {
        (defense_started, broken) = crate::db::wars::sync_alliance(&mut tx, season, Some(id), &ev_now, ev_tick)
            .await.map_err(db_err)?;
    }
    let mut log = PlayerLogInput::new(season, uid, &role.username, fid, "diplomacy", &summary);
    if let Some(target) = recipient {
        log = log.with_target(target);
    }
    if private {
        log = log.with_visibility(LOG_VISIBILITY_DIPLOMACY_PARTIES);
    }
    insert_player_log(&mut *tx, log).await.map_err(db_err)?;
    for (users, title, body) in &notices {
        // 申請通知は受信時の所属を履歴取得時にも照合する。
        let scope = if request_action && *title != "同盟加盟" { recipient } else { None };
        let rows = AppState::build_bulk_user_notifications(users, "faction", title, body, None, scope, Some(uid));
        crate::db::insert_user_notifications_in_tx(&mut tx, season, &rows).await.map_err(db_err)?;
    }
    // 申請の更新は申請元と現盟主のみ。従来の招待は送信同盟全体にも届ける。
    let audience = if private && request_action {
        Some(sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id IN (?,?)")
            .bind(fid).bind(recipient).fetch_all(&mut *tx).await.map_err(db_err)?)
    } else if private {
        let invited = if declining { fid } else { recipient.ok_or_else(conflict)? };
        Some(sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM faction_members WHERE faction_id=? OR faction_id IN
             (SELECT faction_id FROM alliance_members WHERE season_id=? AND alliance_id=?)")
            .bind(invited).bind(season).bind(invitation_alliance.ok_or_else(conflict)?)
            .fetch_all(&mut *tx).await.map_err(db_err)?)
    } else { None };
    let sync = if defense_started {
        plan_alliance_supply(state, &mut tx, season).await.map_err(db_err)?
    } else {
        sync_after_exit(state, &mut tx, season, before, None, rules.supply_cut_abandon_ticks > 0)
            .await.map_err(db_err)?
    };
    tx.commit().await.map_err(db_err)?;
    publish_alliance_supply(state, sync);
    if !private {
        state.invalidate_diplomacy_cache();
        if scope_changed { state.invalidate_factions_cache(); }
    }
    for (mut users, title, body) in notices {
        users.retain(|&id| id != uid);
        if request_action && title != "同盟加盟" {
            state.send_event_to_users(&users, encode_event_json(r#"{"type":"alliance_request_notice"}"#));
            continue;
        }
        let push_queued = state.enqueue_push_to_users(
            &users, title, &body, "faction", format!("alliance-{title}-{fid}"),
        ) > 0;
        state.send_event_to_users(&users, encode_event_json(&json!({
            "push_queued": push_queued,
            "type":if invite { "alliance_invited" } else { "alliance_notice" },
            "invited":recipient,"title":title,"message":body
        }).to_string()));

    }

    if let Some((recipients, body, alliance_id)) = join_notice {
        let member_id = join_member_id.unwrap_or(0);
        let tag = alliance_join_push_tag(season, alliance_id, member_id);
        let target_uids: Vec<i64> = recipients
            .iter()
            .map(|&(target_uid, _)| target_uid)
            .filter(|&target_uid| target_uid != uid)
            .collect();
        if !target_uids.is_empty() {
            let push_queued = state.enqueue_push_to_users(
                &target_uids, "同盟加盟", &body, "faction", tag,
            ) > 0;
            for (target_uid, notif_id) in recipients {
                if target_uid == uid {
                    continue;
                }
                state.send_event_to_user(target_uid, encode_event_json(&json!({
                    "push_queued": push_queued,
                    "type": "alliance_notice",
                    "title": "同盟加盟",
                    "message": body,
                    "server_id": notif_id,
                }).to_string()));
            }
        }
    }

    let changed = json!({"type":"alliance_changed","protection_broken_faction_ids":broken}).to_string();
    let event = encode_event_json(if private && request_action {
        r#"{"type":"alliance_requests_changed"}"#
    } else if !scope_changed {
        r#"{"type":"alliance_changed","scope_changed":false}"#
    } else {
        &changed
    });
    if let Some(users) = audience {
        state.send_event_to_users(&users, event);
    } else {
        state.broadcast_event_frame(event);
    }
    Ok(Json(json!({"ok":true})).into_response())
}

// 交戦確定と同じTXに補給の復旧を保存し、盤面への適用は呼び出し元のコミット後に限る。
/// 同盟の途中加盟における一意な Push 通知タグを生成する。
pub(crate) fn alliance_join_push_tag(season: i64, alliance_id: i64, member_id: i64) -> String {
    format!("alliance-join-{season}-{alliance_id}-{member_id}")
}

/// 同盟の途中加盟通知を既存加盟国（生存勢力）の各ユーザーへ永続化し、`(user_id, notification_id)` と本文を返す。
pub(crate) async fn insert_alliance_join_notices_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    alliance_id: i64,
    joining_fid: i64,
    actor_uid: Option<i64>,
) -> Result<(Vec<(i64, i64)>, String), sqlx::Error> {
    let joining_name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
        .bind(joining_fid)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or_default();
    let existing_users: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM faction_members WHERE faction_id IN
         (SELECT m.faction_id FROM alliance_members m
          JOIN factions f ON f.season_id=m.season_id AND f.id=m.faction_id AND f.is_extinct=0
          WHERE m.season_id=?1 AND m.alliance_id=?2 AND m.faction_id!=?3)")
        .bind(season)
        .bind(alliance_id)
        .bind(joining_fid)
        .fetch_all(&mut **tx)
        .await?;
    let body = format!("「{joining_name}」が同盟に加盟しました。");
    if existing_users.is_empty() {
        return Ok((Vec::new(), body));
    }
    let rows = AppState::build_bulk_user_notifications(
        &existing_users, "faction", "同盟加盟", &body, None, None, actor_uid,
    );
    let inserted = crate::db::insert_user_notifications_returning_ids_in_tx(tx, season, &rows).await?;
    Ok((inserted, body))
}

pub(crate) async fn plan_alliance_supply(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, season: i64,
) -> Result<Option<crate::board::SupplyTickSyncPlan>, sqlx::Error> {
    if state.board.read().cell_encirclement.is_empty() { return Ok(None); }
    let (wars, support) = super::abandon::load_supply_diplomacy_in_tx(tx, season).await?;
    let plan = crate::board::plan_supply_after_diplomacy(
        &state.board.read(), None, &wars, &support.unwrap_or_default(),
        state.current_game_rules().supply_cut_abandon_ticks > 0,
    );
    crate::db::delete_encirclement_cells_in_tx(tx, season, &plan.removed).await?;
    crate::db::upsert_encirclement_cells_in_tx(tx, season, &plan.upserts).await?;
    Ok(Some(plan))
}

pub(crate) async fn reconcile_alliance_wars(
    state: &AppState, tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>, season: i64,
) -> Result<(Option<crate::board::SupplyTickSyncPlan>, Vec<i64>), sqlx::Error> {
    let (started, broken) = crate::db::wars::sync_alliance(tx, season, None, &crate::db::now_rfc3339(),
        i64::from(state.current_tick_number())).await?;
    let plan = if started { plan_alliance_supply(state, tx, season).await? } else { None };
    Ok((plan, broken))
}

pub(crate) fn publish_alliance_supply(state: &AppState, plan: Option<crate::board::SupplyTickSyncPlan>) {
    if let Some(plan) = plan {
        if state.board.write().apply_supply_tick_sync_in_place(&plan) {
            state.invalidate_encirclement_cache();
        }
    }
}

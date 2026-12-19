use super::*;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WarAction {
    Join,
    Propose,
    Respond { offer_id: i64, accept: bool },
    Cancel { offer_id: i64 },
}

pub async fn change_campaign(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(war): Path<i64>,
    Json(action): Json<WarAction>,
) -> Response {
    let uid = match authenticate_user_with_rate_limit(&state, addr, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run_uncancellable_mutation(async move {
        match change(&state, &headers, uid, war, action).await {
            Ok(r) | Err(r) => r,
        }
    })
    .await
}

async fn change(
    state: &AppState,
    headers: &HeaderMap,
    uid: i64,
    war: i64,
    action: WarAction,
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
    let now = crate::db::now_rfc3339();
    let joining = matches!(action, WarAction::Join);
    if joining && !crate::db::wars::join_invited(&mut tx, season, war, fid, &now).await.map_err(db)? {
        return Err(stale());
    }
    let reps:Option<(i64,i64)>=sqlx::query_as("SELECT rep_a,rep_b FROM war_joint j JOIN campaigns c ON j.war_id=c.id WHERE j.war_id=? AND c.season_id=? LIMIT 1")
      .bind(war).bind(season).fetch_optional(&mut *tx).await.map_err(db)?;
    let (a, b) = reps.ok_or_else(stale)?;
    let accepting = matches!(action, WarAction::Respond { accept: true, .. });
    let recipients:Vec<i64>=sqlx::query_scalar("SELECT DISTINCT user_id FROM faction_members WHERE user_id!=?1 AND
        (faction_id IN (?2,?3) OR (?4 AND faction_id IN (SELECT faction_a FROM war_joint WHERE war_id=?5 UNION SELECT faction_b FROM war_joint WHERE war_id=?5)))")
        .bind(uid).bind(a).bind(b).bind(joining||accepting).bind(war).fetch_all(&mut *tx).await.map_err(db)?;
    let mut reject_cd_key = None;
    let msg = if joining {
        "侵略側に参戦しました"
    } else {
        let other = if fid == a {
            b
        } else if fid == b {
            a
        } else {
            return Err(api_err(
                StatusCode::FORBIDDEN,
                "陣営の代表勢力のみ一括停戦できます",
            ));
        };
        match action {
            WarAction::Propose => {
                if let Some(remain) = remaining_cooldown_secs(
                    &state.campaign_ceasefire_reject_cooldown,
                    &(war, fid),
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
                    &(war, fid),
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
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO war_offers(war_id,sender,recipient,expires_tick,effective_tick) VALUES(?,?,?,?,?)",
                )
                .bind(war)
                .bind(fid)
                .bind(other)
                .bind(expiry).bind(effective)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                if res.rows_affected() == 0 {
                    return Err(stale());
                }
                "一括停戦を提案しました"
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
                "一括停戦の提案を取り消しました"
            }
            WarAction::Respond { offer_id, accept } => {
                let effective:i64 = sqlx::query_scalar(
                    "DELETE FROM war_offers WHERE id=? AND war_id=? AND sender=? AND recipient=? AND expires_tick>(SELECT ticks FROM membership_clock) RETURNING effective_tick")
                    .bind(offer_id).bind(war).bind(other).bind(fid).fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(stale)?;
                if accept {
                    sqlx::query("DELETE FROM war_offers WHERE war_id=?").bind(war).execute(&mut *tx).await.map_err(db)?;
                    sqlx::query("INSERT INTO ceasefire_schedules VALUES(?,?,?,?,?)")
                        .bind(season).bind(war).bind(other).bind(fid).bind(effective).execute(&mut *tx).await.map_err(db)?;
                    "一括停戦を承認しました。発効まで交戦は続きます"
                } else {
                    reject_cd_key = Some((war, other));
                    "一括停戦の提案を拒否しました"
                }
            }
            WarAction::Join => unreachable!(),
        }
    };
    let should_invalidate_all = joining || matches!(action, WarAction::Respond { accept: true, .. });
    let should_send_push = !matches!(
        action,
        WarAction::Cancel { .. } | WarAction::Respond { accept: false, .. }
    );
    let cancel_cd_key = if matches!(action, WarAction::Cancel { .. }) {
        Some((war, fid))
    } else {
        None
    };
    let name: String = sqlx::query_scalar("SELECT name FROM factions WHERE id=?")
        .bind(fid)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let body = format!("戦争 #{war} ・{name}　{msg}");
    insert_player_log(
        &mut *tx,
        PlayerLogInput::new(season, uid, &role.username, fid, "diplomacy", &body),
    )
    .await
    .map_err(db)?;
    let kind = if joining { "war" } else { "ceasefire" };
    let title = if matches!(action, WarAction::Propose) { "一括停戦提案" } else { "戦況更新" };
    let notices = AppState::build_bulk_user_notifications(
        &recipients,
        kind,
        title,
        &body,
        None,
        None,
        None,
    );
    crate::db::insert_user_notifications_in_tx(&mut tx, season, &notices)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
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
    state.broadcast_event_frame(encode_event_json(r#"{"type":"campaign_changed"}"#));
    state.send_event_to_users(
        &recipients,
        encode_event_json(
            &serde_json::json!({"type":"campaign_notice","title":title,"message":body,"kind":kind,"push_target":should_send_push}).to_string(),
        ),
    );
    if should_send_push {
        state.enqueue_push_to_users(
            &recipients,
            title,
            body,
            kind,
            format!("campaign-{war}"),
        );
    }
    Ok(Json(serde_json::json!({"ok":true})).into_response())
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
}

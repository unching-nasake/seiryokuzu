use crate::board::GameRulesConfig;
use sqlx::SqliteConnection;

// war_id = 0 は個別交戦、正数は同盟戦争。所属期間と同じ永続Tickを使う。
pub enum ProposalWindow {
    Scheduled,
    Cooldown(i64),
    Open { expiry: i64, effective: i64 },
}

pub async fn deadlines(
    db: &mut SqliteConnection,
    season: i64,
    war: i64,
    sender: i64,
    recipient: i64,
    rules: GameRulesConfig,
) -> Result<ProposalWindow, sqlx::Error> {
    let (tick, scheduled, remaining): (i64, bool, Option<i64>) = sqlx::query_as(
        "SELECT ticks,
    EXISTS(SELECT 1 FROM ceasefire_schedules WHERE season_id=?1 AND war_id=?2
        AND (?2>0 OR (sender=?3 AND recipient=?4) OR (sender=?4 AND recipient=?3))),
    (SELECT MAX(until_tick-ticks) FROM ceasefire_cooldowns WHERE season_id=?1 AND war_id=?2
        AND sender=?3 AND (?2>0 OR recipient=?4) AND until_tick>ticks)
    FROM membership_clock WHERE id=1",
    )
    .bind(season)
    .bind(war)
    .bind(sender)
    .bind(recipient)
    .fetch_one(db)
    .await?;
    if scheduled {
        return Ok(ProposalWindow::Scheduled);
    }
    if let Some(ticks) = remaining {
        return Ok(ProposalWindow::Cooldown(ticks));
    }
    let expiry = tick + i64::from(rules.ceasefire_proposal_ticks);
    Ok(ProposalWindow::Open {
        expiry,
        effective: expiry + i64::from(rules.ceasefire_grace_ticks),
    })
}

pub struct Notice {
    pub users: Vec<i64>,
    pub title: &'static str,
    pub body: String,
    pub pair: Option<(i64, i64)>,
    pub expired_offer: Option<(i64, i64)>,
}

pub async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    rules: GameRulesConfig,
) -> Result<Vec<Notice>, sqlx::Error> {
    let ev_tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut **tx, season).await;
    advance_at_tick(tx, season, rules, ev_tick).await
}

pub async fn advance_at_tick(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    rules: GameRulesConfig,
    ev_tick: i64,
) -> Result<Vec<Notice>, sqlx::Error> {
    let tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1")
        .fetch_one(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM ceasefire_cooldowns WHERE until_tick<=?")
        .bind(tick)
        .execute(&mut **tx)
        .await?;
    let mut expired: Vec<(i64, i64, i64)> = sqlx::query_as(
        "DELETE FROM ceasefire_proposals WHERE expires_tick<=? AND season_id=?
         RETURNING 0,from_faction_id,to_faction_id",
    )
    .bind(tick)
    .bind(season)
    .fetch_all(&mut **tx)
    .await?;
    let joint: Vec<(i64, i64, i64)> = sqlx::query_as(
        "DELETE FROM war_offers WHERE expires_tick<=?
         AND EXISTS(SELECT 1 FROM campaigns WHERE id=war_offers.war_id AND season_id=?)
         RETURNING war_id,sender,recipient",
    )
    .bind(tick)
    .bind(season)
    .fetch_all(&mut **tx)
    .await?;
    expired.extend(joint);
    let due: Vec<(i64, i64, i64)> = sqlx::query_as(
        "DELETE FROM ceasefire_schedules WHERE season_id=? AND effective_tick<=?
         RETURNING war_id,sender,recipient",
    )
    .bind(season)
    .bind(tick)
    .fetch_all(&mut **tx)
    .await?;
    let mut notices = Vec::new();
    for (active, (war, a, b)) in expired
        .into_iter()
        .map(|x| (false, x))
        .chain(due.into_iter().map(|x| (true, x)))
    {
        let mut log_a = a;
        let mut log_b = b;
        let users: Vec<i64> = if active && war > 0 {
            // 交戦レコード削除前に、実際に一括停戦の対象となる勢力と現代表を確定しログと通知の対象をそろえる
            let joint_rows: Vec<(i64, i64, i64, i64)> = sqlx::query_as(
                "SELECT faction_a, faction_b, rep_a, rep_b FROM war_joint WHERE war_id = ?",
            )
            .bind(war)
            .fetch_all(&mut **tx)
            .await?;
            let Some(&(_, _, rep_a, rep_b)) = joint_rows.first() else {
                continue;
            };
            if a == rep_b || b == rep_a {
                log_a = rep_b;
                log_b = rep_a;
            } else {
                log_a = rep_a;
                log_b = rep_b;
            }
            // 発効時点の両代表（未参戦の現盟主を含む）と実交戦勢力を統合して重複なく通知する。
            let mut active_factions =
                std::collections::HashSet::with_capacity(joint_rows.len() * 2 + 2);
            for (fa, fb, ra, rb) in joint_rows {
                active_factions.insert(fa);
                active_factions.insert(fb);
                active_factions.insert(ra);
                active_factions.insert(rb);
            }
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (",
            );
            let mut sep = qb.separated(", ");
            for fid in active_factions {
                sep.push_bind(fid);
            }
            qb.push(")");
            qb.build_query_scalar::<i64>().fetch_all(&mut **tx).await?
        } else {
            sqlx::query_scalar(
                "SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (?1, ?2)",
            )
            .bind(a)
            .bind(b)
            .fetch_all(&mut **tx)
            .await?
        };
        let title = if active {
            let duration = i64::from(rules.ceasefire_duration_ticks);
            let now = super::now_rfc3339();
            if war > 0 {
                if !end_joint_at_tick(tx, season, war, duration, &now, ev_tick).await? {
                    continue;
                }
                "一括停戦発効"
            } else {
                let (fa, fb) = (a.min(b), a.max(b));
                let ended_row: Option<(i64, i64, Option<i64>, i64, i64, Option<i64>)> =
                    sqlx::query_as(
                        "DELETE FROM diplomacy_wars WHERE season_id=? AND faction_a=? AND faction_b=?
                         RETURNING faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, war_id",
                    )
                    .bind(season)
                    .bind(fa)
                    .bind(fb)
                    .fetch_optional(&mut **tx)
                    .await?;
                let Some((ea, eb, attacker, a_cap, b_cap, wid)) = ended_row else {
                    continue;
                };
                let payload = serde_json::json!({
                    "a": ea,
                    "b": eb,
                    "attacker": attacker,
                    "war_id": wid,
                    "a_captures": a_cap,
                    "b_captures": b_cap,
                    "reason": "ceasefire",
                });
                super::timelapse_diplomacy::record_timelapse_event_in_tx(
                    &mut **tx,
                    season,
                    ev_tick,
                    "war_ended",
                    Some(ea),
                    Some(eb),
                    &payload,
                    &now,
                )
                .await?;
                super::reconcile_auto_paint_after_war_end_in_tx(tx, season, fa, fb).await?;
                if duration > 0 {
                    sqlx::query(
                        "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
                         VALUES(?,?,?,?,?) ON CONFLICT(season_id,faction_a,faction_b) DO UPDATE SET
                         remaining_ticks=excluded.remaining_ticks,started_at=excluded.started_at",
                    ).bind(season).bind(fa).bind(fb).bind(duration).bind(now).execute(&mut **tx).await?;
                }
                "停戦発効"
            }
        } else {
            if rules.ceasefire_expiry_cooldown_ticks > 0 {
                sqlx::query("INSERT OR REPLACE INTO ceasefire_cooldowns VALUES(?,?,?,?,?)")
                    .bind(season)
                    .bind(war)
                    .bind(a)
                    .bind(b)
                    .bind(tick + i64::from(rules.ceasefire_expiry_cooldown_ticks))
                    .execute(&mut **tx)
                    .await?;
            }
            if war == 0 {
                let members: Vec<i64> =
                    sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id=?")
                        .bind(b)
                        .fetch_all(&mut **tx)
                        .await?;
                super::mark_action_notifications_read_in_tx(
                    tx,
                    season,
                    "ceasefire_offer",
                    a,
                    Some(&members),
                )
                .await?;
                "停戦提案の自動失効"
            } else {
                "一括停戦提案の自動失効"
            }
        };
        let body = if war > 0 {
            format!("戦争 #{war} ・{title}")
        } else {
            let (left, right): (String, String) = sqlx::query_as(
                "SELECT a.name,b.name FROM factions a,factions b WHERE a.id=? AND b.id=?",
            )
            .bind(a)
            .bind(b)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_else(|| (a.to_string(), b.to_string()));
            format!("「{left}」と「{right}」の{title}")
        };
        super::insert_player_log(
            &mut **tx,
            super::PlayerLogInput::new(season, 0, "システム", log_a, "diplomacy", &body)
                .with_target(log_b),
        )
        .await?;
        notices.push(Notice {
            users,
            title,
            body,
            pair: (active && war == 0).then_some((a.min(b), a.max(b))),
            expired_offer: (!active && war == 0).then_some((a, b)),
        });
    }
    Ok(notices)
}

#[cfg(test)]
pub(crate) async fn end_joint(
    db: &mut sqlx::SqliteConnection,
    season: i64,
    war: i64,
    ticks: i64,
    now: &str,
) -> Result<bool, sqlx::Error> {
    let ev_tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut *db, season).await;
    end_joint_at_tick(db, season, war, ticks, now, ev_tick).await
}

pub(crate) async fn end_joint_at_tick(
    db: &mut sqlx::SqliteConnection,
    season: i64,
    war: i64,
    ticks: i64,
    now: &str,
    ev_tick: i64,
) -> Result<bool, sqlx::Error> {
    // 脱退済み勢力との交戦を残し、参加者の侵攻指定だけを再評価する。
    let ids:Vec<i64>=sqlx::query_scalar("SELECT faction_a FROM war_joint WHERE war_id=?1 UNION SELECT faction_b FROM war_joint WHERE war_id=?1")
        .bind(war).fetch_all(&mut *db).await?;
    if ids.is_empty() {
        return Ok(false);
    }
    if ticks > 0 {
        sqlx::query(
            "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
            SELECT ?,faction_a,faction_b,?,? FROM war_joint WHERE war_id=?
            ON CONFLICT(season_id,faction_a,faction_b) DO UPDATE SET
                remaining_ticks = MAX(remaining_ticks, excluded.remaining_ticks),
                started_at = excluded.started_at",
        )
        .bind(season)
        .bind(ticks)
        .bind(now)
        .bind(war)
        .execute(&mut *db)
        .await?;
    }
    // 脱退国の個別戦争が残っても、一括停戦した陣営への参戦募集は終了する。
    sqlx::query("DELETE FROM war_members WHERE war_id=? AND attacking AND NOT joined")
        .bind(war)
        .execute(&mut *db)
        .await?;
    // 脱退国の個別戦が残っていても、一括停戦で終了する陣営同士の自動参戦待ちは同じTXで削除する。
    sqlx::query(
        "DELETE FROM war_wait
         WHERE war_id = ?1
           AND EXISTS (
             SELECT 1
             FROM war_roster a
             JOIN war_roster d ON d.war_id = a.war_id AND d.fid = war_wait.defender
             JOIN war_joint j ON j.war_id = ?1
             WHERE a.war_id = ?1
               AND a.fid = war_wait.attacker
               AND a.representative IS NOT NULL
               AND d.representative IS NOT NULL
               AND (a.seat IS NOT NULL OR d.seat IS NOT NULL)
               AND (
                 (a.representative = j.rep_a AND d.representative = j.rep_b)
                 OR (a.representative = j.rep_b AND d.representative = j.rep_a)
               )
           )",
    )
    .bind(war)
    .execute(&mut *db)
    .await?;
    // 残りの参戦待ちは archive_war が攻撃国ごとに削除し、脱退国との正当な個別待機は残す。
    let ended_rows: Vec<(i64, i64, Option<i64>, i64, i64, Option<i64>)> = sqlx::query_as(
        "DELETE FROM diplomacy_wars WHERE war_id=?1 AND (faction_a,faction_b) IN
        (SELECT faction_a,faction_b FROM war_joint WHERE war_id=?1)
        RETURNING faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, war_id",
    )
    .bind(war)
    .fetch_all(&mut *db)
    .await?;
    if !ended_rows.is_empty() {
        for (ea, eb, attacker, a_cap, b_cap, wid) in ended_rows {
            let payload = serde_json::json!({
                "a": ea,
                "b": eb,
                "attacker": attacker,
                "war_id": wid,
                "a_captures": a_cap,
                "b_captures": b_cap,
                "reason": "joint_ceasefire",
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut *db,
                season,
                ev_tick,
                "war_ended",
                Some(ea),
                Some(eb),
                &payload,
                now,
            )
            .await?;
        }
    }
    crate::db::reconcile_auto_paint_for_factions_in_tx(db, season, &ids).await?;
    Ok(true)
}

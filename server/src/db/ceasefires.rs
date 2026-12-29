use crate::board::GameRulesConfig;
use sqlx::SqliteConnection;

// war_id = 0 は個別交戦、正数は同盟戦争。所属期間と同じ永続Tickを使う。
pub enum ProposalWindow {
    Scheduled,
    Cooldown(i64),
    Open { expiry: i64, effective: i64 },
}

// 個別と一括は予約のキーが異なる。同じ戦線を二重に予約しないよう、
// 提案時と承認時の両方で、もう一方の形式の予約を確認する。
pub(crate) async fn overlaps_other_schedule(
    db: &mut SqliteConnection, season: i64, war: i64, sender: i64, recipient: i64,
) -> Result<bool, sqlx::Error> {
    let sql = if war == 0 {
        // 署名後に加わった戦線には一括停戦の予約は及ばない。
        "SELECT EXISTS(SELECT 1 FROM war_joint j JOIN resolved_schedules s ON s.war_id=j.war_id
         WHERE s.season_id=?1 AND j.faction_a=min(?2,?3) AND j.faction_b=max(?2,?3)
           AND j.rep_a IN (s.rep1,s.rep2) AND j.rep_b IN (s.rep1,s.rep2)
           AND (s.signed_pairs IS NULL OR EXISTS(SELECT 1 FROM json_each(s.signed_pairs)
                WHERE value->>0=j.faction_a AND value->>1=j.faction_b)))"
    } else {
        "SELECT EXISTS(SELECT 1 FROM ceasefire_schedules s JOIN war_joint j
           ON j.faction_a=min(s.sender,s.recipient) AND j.faction_b=max(s.sender,s.recipient)
         WHERE s.season_id=?1 AND s.war_id=0 AND j.rep_a IN (?2,?3) AND j.rep_b IN (?2,?3)
           AND j.war_id=?4)"
    };
    let query = sqlx::query_scalar(sql).bind(season).bind(sender).bind(recipient);
    let query = if war == 0 { query } else { query.bind(war) };
    query.fetch_one(db).await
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
    EXISTS(SELECT 1 FROM resolved_schedules WHERE season_id=?1 AND war_id=?2
        AND ((rep1=?3 AND rep2=?4) OR (rep1=?4 AND rep2=?3))),
    (SELECT MAX(until_tick-ticks) FROM ceasefire_cooldowns WHERE season_id=?1 AND war_id=?2
        AND sender=?3 AND recipient=?4 AND until_tick>ticks)
    FROM membership_clock WHERE id=1",
    )
    .bind(season)
    .bind(war)
    .bind(sender)
    .bind(recipient)
    .fetch_one(&mut *db)
    .await?;
    if scheduled || overlaps_other_schedule(db, season, war, sender, recipient).await? {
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
    pub war_ended: bool,
    pub users: Vec<i64>,
    pub title: &'static str,
    pub body: String,
    pub pair: Option<(i64, i64)>,
    pub expired_offer: Option<(i64, i64)>,
    pub protectorate_changed: bool,
    pub alliance_changed: bool,
    pub ban_changed: bool,
}

// DB・WS・Push が共通で使う通知を、配信前に署名勢力とその他の参戦国に分ける。
async fn notify_failure(
    db: &mut SqliteConnection, notices: &mut Vec<Notice>, users: Vec<i64>,
    signers: Option<(i64, i64)>, prefix: &str, body: String,
) -> Result<(), sqlx::Error> {
    let failure = |users, body| Notice {
        war_ended: false, users, title: "停戦条件不成立", body,
        pair: None, expired_offer: None, protectorate_changed: false, alliance_changed: false, ban_changed: false,
    };
    if let Some((a,b)) = signers {
        let private: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (?,?)",
        ).bind(a).bind(b).fetch_all(db).await?;
        let signed: std::collections::HashSet<_> = private.iter().copied().collect();
        let others: Vec<_> = users.into_iter().filter(|u| !signed.contains(u)).collect();
        if !others.is_empty() {
            notices.push(failure(others, format!("{prefix}一括停戦の条件不成立・交戦継続")));
        }
        if !private.is_empty() { notices.push(failure(private, body)); }
    } else {
        notices.push(failure(users, body));
    }
    Ok(())
}

#[cfg(test)]
pub async fn advance(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    rules: GameRulesConfig,
) -> Result<Vec<Notice>, sqlx::Error> {
    let ev_tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut **tx, season).await;
    advance_at_tick(tx, season, rules, ev_tick).await
}

#[cfg(test)]
pub async fn advance_at_tick(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    rules: GameRulesConfig,
    ev_tick: i64,
) -> Result<Vec<Notice>, sqlx::Error> {
    advance_at_tick_with_plans(tx, season, rules, ev_tick, &[], &Default::default()).await
}

// 代表で絞り込む前に同一予約の全代表組を数える。無条件予約は各組へ継承できる。
macro_rules! schedule_query {
    ($query:literal) => {
        concat!("WITH classified AS (
            SELECT r.*, terms_json!='[]' AND (sender!=rep1 OR recipient!=rep2 OR
                count(*) OVER (PARTITION BY season_id,war_id,sender,recipient)>1 OR EXISTS(
                    SELECT 1 FROM peace_signatures ps JOIN ceasefire_schedules cs ON cs.rowid=ps.schedule_id
                    WHERE cs.season_id=r.season_id AND cs.war_id=r.war_id AND cs.sender=r.sender AND cs.recipient=r.recipient
                      AND NOT EXISTS(SELECT 1 FROM joint_fronts j WHERE j.war_id=r.war_id
                        AND j.faction_a=ps.a AND j.faction_b=ps.b AND j.rep_a IN (r.rep1,r.rep2) AND j.rep_b IN (r.rep1,r.rep2)
                        AND (ps.a,ps.b) IN (SELECT value->>0,value->>1 FROM json_each(r.signed_pairs)))
                )) AS changed
            FROM resolved_schedules r WHERE rep1 IS NOT NULL AND rep2 IS NOT NULL
        ) ", $query)
    }
}
pub(crate) use schedule_query;

// 事前計画と確定処理で順序と当事者の判定を共有する。条件付き合意は代表の交代・分裂時に移転しない。
pub(crate) async fn due_schedules<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Sqlite>, season: i64, tick: i64,
) -> Result<Vec<(i64, i64, i64, String, Option<String>, bool, i64, i64)>, sqlx::Error> {
    sqlx::query_as(
        schedule_query!("SELECT war_id,rep1,rep2,terms_json,
          CASE WHEN war_id>0 THEN (
            SELECT json_group_array(json_array(j.faction_a,j.faction_b))
            FROM joint_fronts j WHERE j.war_id=s.war_id
              AND j.rep_a IN (s.rep1,s.rep2) AND j.rep_b IN (s.rep1,s.rep2)
              AND (s.signed_pairs IS NULL OR (j.faction_a,j.faction_b) IN
                (SELECT value->>0,value->>1 FROM json_each(s.signed_pairs)))
          ) END,
          NOT changed,sender,recipient
         FROM classified s WHERE season_id=? AND effective_tick<=?
           AND rep1 IS NOT NULL AND rep2 IS NOT NULL
         ORDER BY effective_tick,war_id,rep1,rep2"),
    ).bind(season).bind(tick).fetch_all(db).await
}

pub async fn advance_at_tick_with_plans(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season: i64,
    rules: GameRulesConfig,
    ev_tick: i64,
    plans: &[super::ceasefire_terms::PlannedConditionalCeasefire],
    provisional: &std::collections::HashSet<(i64, i64, i64)>,
) -> Result<Vec<Notice>, sqlx::Error> {
    let tick: i64 = sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id=1")
        .fetch_one(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM ceasefire_cooldowns WHERE until_tick<=?")
        .bind(tick)
        .execute(&mut **tx)
        .await?;
    let mut expired: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "DELETE FROM ceasefire_proposals WHERE expires_tick<=? AND season_id=?
         RETURNING 0,from_faction_id,to_faction_id,'[]'",
    )
    .bind(tick)
    .bind(season)
    .fetch_all(&mut **tx)
    .await?;
    let joint: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "DELETE FROM war_offers WHERE expires_tick<=?
         AND EXISTS(SELECT 1 FROM campaigns WHERE id=war_offers.war_id AND season_id=?)
         RETURNING war_id,sender,recipient,'[]'",
    )
    .bind(tick)
    .bind(season)
    .fetch_all(&mut **tx)
    .await?;
    expired.extend(joint);
    let due = due_schedules(&mut **tx, season, tick).await?;
    sqlx::query("DELETE FROM ceasefire_schedules WHERE season_id=? AND effective_tick<=?")
        .bind(season).bind(tick).execute(&mut **tx).await?;
    // 計画で反映済みの割譲を、発効対象のないままコミットさせない。
    for plan in plans {
        if let super::ceasefire_terms::PlannedConditionalCeasefire::Execute { war_id, sender, recipient, .. } = plan {
            if *war_id > 0 && !due.iter().any(|(w,a,b,raw,pairs,same,..)|
                w == war_id && a == sender && b == recipient && *same && raw != "[]" &&
                pairs.as_deref().is_some_and(|p| p != "[]")) {
                return Err(sqlx::Error::Protocol("一括停戦の発効計画が変わりました".into()));
            }
        }
    }
    let mut notices = Vec::new();
    // 最後の交戦が終了すると campaigns と名簿が削除されるため、処理前に戦争名を保持する。
    let mut titles = std::collections::HashMap::new();
    let mut invalid_users = std::collections::HashMap::<(i64,i64,i64), std::collections::BTreeSet<i64>>::new();
    for (active, (war, a, b, terms_raw), signed_pairs, unchanged, signers) in expired
        .into_iter()
        .map(|x| (false, x, None, true, None))
        .chain(due.into_iter().map(|(war, a, b, raw, pairs, same, from, to)| (true, (war, a, b, raw), pairs, same, (war > 0).then_some((from,to)))))
    {
        if war > 0 && !titles.contains_key(&war) {
            titles.insert(war, super::wars::campaign_title(tx, war).await?);
        }
        let prefix = titles.get(&war).map(|name| format!("{name}・")).unwrap_or_default();
        let mut log_a = a;
        let mut log_b = b;
        let users: Vec<i64> = if active && war > 0 {
            // 交戦レコード削除前に、実際に一括停戦の対象となる勢力と現代表を確定しログと通知の対象をそろえる
            // 発効前に盟主が替わった場合は同じ陣営の現盟主へ引き継ぐ。
            // 無所属の保護国・宗主国には別勢力の合意を引き継がせない。
            let (rep1,rep2) = (a,b);
            let joint_rows: Vec<(i64, i64, i64, i64)> = sqlx::query_as(
                "SELECT faction_a, faction_b, rep_a, rep_b FROM joint_fronts WHERE war_id = ?1 AND rep_a IN (?2,?3) AND rep_b IN (?2,?3) AND (?4 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?4)))",
            )
            .bind(war).bind(rep1).bind(rep2).bind(&signed_pairs)
            .fetch_all(&mut **tx)
            .await?;
            // 先行解散で戦線が消えた場合にも署名者へ不成立を知らせる。
            let expected = signed_pairs.as_deref().and_then(|s| serde_json::from_str::<Vec<(i64,i64)>>(s).ok());
            if terms_raw != "[]" && expected.as_ref().is_some_and(|pairs| pairs.len() != joint_rows.len()) {
                if plans.iter().any(|p| matches!(p,
                    super::ceasefire_terms::PlannedConditionalCeasefire::Execute { war_id, sender, recipient, .. }
                        if (*war_id,*sender,*recipient)==(war,a,b))) {
                    return Err(sqlx::Error::Protocol("署名戦線と発効計画が一致しません".into()));
                }
                let recipients = sqlx::query_scalar::<_,i64>("SELECT user_id FROM faction_members WHERE faction_id IN (?,?)")
                    .bind(a).bind(b).fetch_all(&mut **tx).await?;
                invalid_users.entry((war,a,b)).or_default().extend(recipients);
                continue;
            }
            let Some(&(_, _, rep_a, rep_b)) = joint_rows.first() else {
                continue;
            };
            if rep1 == rep_b || rep2 == rep_a {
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
        if let Some((from,to)) = signers.filter(|_| !unchanged) {
            invalid_users.entry((war,from,to)).or_default().extend(users);
            continue;
        }
        if active && terms_raw != "[]" {
            let parsed_terms = match super::ceasefire_terms::parse_terms_json_strict(&terms_raw) {
                Ok(terms) => terms,
                Err(reason) => {
                    let (left, right): (String, String) = sqlx::query_as(
                        "SELECT a.name,b.name FROM factions a,factions b WHERE a.id=? AND b.id=?",
                    )
                    .bind(a)
                    .bind(b)
                    .fetch_optional(&mut **tx)
                    .await?
                    .unwrap_or_else(|| (a.to_string(), b.to_string()));
                    let body = format!(
                        "{prefix}「{left}」↔「{right}」条件付き停戦不成立・交戦継続（読取失敗: {reason}）"
                    );
                    super::insert_player_log(
                        &mut **tx,
                        super::PlayerLogInput::new(season, 0, "システム", a, "diplomacy", &format!("{prefix}「{left}」↔「{right}」停戦不成立・交戦継続"))
                            .with_target(b),
                    )
                    .await?;
                    notify_failure(&mut **tx, &mut notices, users, signers, &prefix, body).await?;
                    continue;
                }
            };
            if !parsed_terms.is_empty() {
                let (left, right): (String, String) = sqlx::query_as(
                    "SELECT a.name,b.name FROM factions a,factions b WHERE a.id=? AND b.id=?",
                )
                .bind(a)
                .bind(b)
                .fetch_optional(&mut **tx)
                .await?
                .unwrap_or_else(|| (a.to_string(), b.to_string()));

                let matched_plan = plans
                    .iter()
                    .find(|p| p.war_id() == war && p.sender() == a && p.recipient() == b)
                    .cloned();
                let resolved_plan = match matched_plan {
                    Some(p) => p,
                    None => {
                        // 盤面シミュレーション無しの直接呼び出し時、割譲なし・保護国条件のみなら DB 上で解決する
                        let has_cession = parsed_terms.iter().any(|t| {
                            matches!(t, super::ceasefire_terms::CeasefireTerm::Cession { .. })
                        });
                        if has_cession {
                            super::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                war_id: war,
                                sender: a,
                                recipient: b,
                                reason: "盤面条件の評価情報が存在しないため停戦条件を履行できませんでした".into(),
                            }
                        } else {
                            let mut invalid_disband = false;
                            let mut releases = Vec::new();
                            let mut release_pairs = std::collections::HashSet::new();
                            let mut formed = None;
                            let mut point_transfer_spec = Vec::new();
                            for t in &parsed_terms {
                                match t {
                                    super::ceasefire_terms::CeasefireTerm::ReleaseProtectorate {
                                        suzerain_faction_id,
                                        protectorate_faction_id,
                                        protectorate_name,
                                    } => {
                                        let exists: bool = sqlx::query_scalar(
                                            "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=? AND suzerain_faction_id=? AND protectorate_faction_id=?)",
                                        )
                                        .bind(season)
                                        .bind(suzerain_faction_id)
                                        .bind(protectorate_faction_id)
                                        .fetch_one(&mut **tx)
                                        .await?;
                                        if exists {
                                            let pname = sqlx::query_scalar::<_, String>(
                                                "SELECT name FROM factions WHERE season_id=? AND id=?",
                                            )
                                            .bind(season)
                                            .bind(protectorate_faction_id)
                                            .fetch_optional(&mut **tx)
                                            .await?
                                            .or_else(|| protectorate_name.clone())
                                            .unwrap_or_else(|| format!("勢力#{protectorate_faction_id}"));
                                            release_pairs.insert((*suzerain_faction_id, *protectorate_faction_id));
                                            releases.push(super::ceasefire_terms::AppliedCeasefireRelease {
                                                suzerain_faction_id: *suzerain_faction_id,
                                                protectorate_faction_id: *protectorate_faction_id,
                                                protectorate_name: pname,
                                            });
                                        }
                                    }
                                    super::ceasefire_terms::CeasefireTerm::Protectorate {
                                        suzerain_faction_id,
                                        protectorate_faction_id,
                                    } => {
                                        formed = Some((*suzerain_faction_id, *protectorate_faction_id));
                                    }
                                    super::ceasefire_terms::CeasefireTerm::DisbandAlliance { faction_id, alliance_id, .. } => {
                                        invalid_disband |= super::ceasefire_terms::led_alliance(tx, season, *faction_id, *alliance_id).await?.is_none();
                                    }
                                    super::ceasefire_terms::CeasefireTerm::AllianceBan { .. } => {}
                                    super::ceasefire_terms::CeasefireTerm::PointTransfer {
                                        from_faction_id,
                                        to_faction_id,
                                        amount,
                                    } => {
                                        point_transfer_spec.push((*from_faction_id, *to_faction_id, *amount));
                                    }
                                    super::ceasefire_terms::CeasefireTerm::Cession { .. } => {}
                                }
                            }
                            let mut payments = Vec::new();
                            let mut pt_check = Ok(());
                            let totals = super::ceasefire_terms::payment_totals(&point_transfer_spec);
                            for (pt_from, pt_to, amount) in point_transfer_spec {
                                let pt_amt = totals[&pt_from];
                                let from_pts: Option<i64> = sqlx::query_scalar(
                                    "SELECT points FROM factions WHERE season_id=? AND id=? AND is_extinct=0",
                                )
                                .bind(season)
                                .bind(pt_from)
                                .fetch_optional(&mut **tx)
                                .await?;
                                let to_alive: bool = sqlx::query_scalar(
                                    "SELECT EXISTS(SELECT 1 FROM factions WHERE season_id=? AND id=? AND is_extinct=0)",
                                )
                                .bind(season)
                                .bind(pt_to)
                                .fetch_one(&mut **tx)
                                .await?;
                                pt_check = if let Some(avail) = from_pts {
                                    if !to_alive {
                                        Err(Ok("ポイント移譲の受取勢力が存在しないため条件不成立です".into()))
                                    } else if i128::from(avail) < pt_amt {
                                        Err(Ok(format!(
                                            "勢力ポイントが不足しています（必要: {pt_amt} / 残高: {avail}）"
                                        )))
                                    } else {
                                        payments.push(super::ceasefire_terms::AppliedCeasefirePointTransfer {
                                            from_faction_id: pt_from,
                                            to_faction_id: pt_to,
                                            amount,
                                        });
                                        Ok(())
                                    }
                                } else {
                                    Err(Ok("ポイント移譲の支払元勢力が存在しないため条件不成立です".into()))
                                };
                                if pt_check.is_err() { break; }
                            }
                            let prot_check = if invalid_disband {
                                Err(Ok(super::ceasefire_terms::DISBAND_INVALID.into()))
                            } else if let Some((suz, prot)) = formed {
                                let already: bool = sqlx::query_scalar(
                                    "SELECT EXISTS(SELECT 1 FROM protectorates WHERE season_id=? AND suzerain_faction_id=? AND protectorate_faction_id=?)",
                                )
                                .bind(season)
                                .bind(suz)
                                .bind(prot)
                                .fetch_one(&mut **tx)
                                .await?;
                                if already {
                                    Ok(())
                                } else {
                                    super::ceasefire_terms::validate_protectorate_term_in_db_with_deltas(
                                        &mut **tx,
                                        season,
                                        suz,
                                        prot,
                                        &release_pairs,
                                        rules.protectorate_max_subjects,
                                        rules.protectorate_suzerain_rank_limit,
                                        0, None,
                                        &parsed_terms,
                                        super::ceasefire_terms::JointScope { war, signed: signed_pairs.as_deref() },
                                    )
                                    .await
                                }
                            } else {
                                Ok(())
                            };
                            match (prot_check, pt_check) {
                                (Ok(()), Ok(())) => {
                                    super::ceasefire_terms::PlannedConditionalCeasefire::Execute {
                                        war_id: war,
                                        sender: a,
                                        recipient: b,
                                        cessions: Vec::new(),
                                        releases,
                                        formed_protectorate: formed,
                                        point_transfer: payments,
                                    }
                                }
                                (Err(Ok(reason)), _) | (_, Err(Ok(reason))) => {
                                    super::ceasefire_terms::PlannedConditionalCeasefire::Failed {
                                        war_id: war,
                                        sender: a,
                                        recipient: b,
                                        reason,
                                    }
                                }
                                (Err(Err(e)), _) | (_, Err(Err(e))) => return Err(e),
                            }
                        }
                    }
                };

                let duration = i64::from(rules.ceasefire_duration_ticks);
                let now = super::now_rfc3339();
                match resolved_plan {
                    super::ceasefire_terms::PlannedConditionalCeasefire::Failed { reason, .. } => {
                        let body = format!(
                            "{prefix}「{left}」↔「{right}」条件付き停戦不成立・交戦継続（{reason}）"
                        );
                        super::insert_player_log(
                            &mut **tx,
                            super::PlayerLogInput::new(season, 0, "システム", a, "diplomacy", &format!("{prefix}「{left}」↔「{right}」停戦不成立・交戦継続"))
                                .with_target(b),
                        )
                        .await?;
                        notify_failure(&mut **tx, &mut notices, users, signers, &prefix, body).await?;
                        continue;
                    }
                    super::ceasefire_terms::PlannedConditionalCeasefire::Execute {
                        cessions,
                        releases,
                        formed_protectorate,
                        point_transfer,
                        ..
                    } => {
                        // 解散以外の条件は通知だけでなく外交ログでも当事者に限定する。
                        let private_terms = war > 0 && parsed_terms.iter().any(|t| matches!(t,
                            super::ceasefire_terms::CeasefireTerm::DisbandAlliance { .. }));
                        let visibility = if private_terms {
                            super::LOG_VISIBILITY_DIPLOMACY_PARTIES
                        } else {
                            super::LOG_VISIBILITY_PUBLIC
                        };
                        // 明細は従来の種別で前方一致検索できるよう、戦争名を末尾に置く。
                        let suffix = titles.get(&war).map(|name| format!("（{name}）")).unwrap_or_default();
                        let (fa, fb) = (a.min(b), a.max(b));
                        if war > 0 {
                            if !end_joint_scope(tx, season, war, duration, &now, ev_tick,
                                Some((log_a, log_b)), signed_pairs.as_deref(), provisional).await? {
                                return Err(sqlx::Error::Protocol("一括停戦の発効対象が変わりました".into()));
                            }
                        } else {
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
                            let war_payload = serde_json::json!({
                                "a": ea,
                                "b": eb,
                                "attacker": attacker,
                                "war_id": wid,
                                "a_captures": a_cap,
                                "b_captures": b_cap,
                                "reason": "ceasefire",
                                "has_terms": true,
                            });
                            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                                &mut **tx,
                                season,
                                ev_tick,
                                "war_ended",
                                Some(ea),
                                Some(eb),
                                &war_payload,
                                &now,
                            )
                            .await?;
                            super::reconcile_auto_paint_after_war_end_in_tx(tx, season, fa, fb).await?;
                            if duration > 0 {
                                sqlx::query(
                                    "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
                                     VALUES(?,?,?,?,?) ON CONFLICT(season_id,faction_a,faction_b) DO UPDATE SET
                                     remaining_ticks=excluded.remaining_ticks,started_at=excluded.started_at",
                                )
                                .bind(season)
                                .bind(fa)
                                .bind(fb)
                                .bind(duration)
                                .bind(&now)
                                .execute(&mut **tx)
                                .await?;
                            }
                        }

                        // 署名した代表以外も、発効時点の名前を一度の問い合わせで固定する。
                        let mut ids = std::collections::BTreeSet::new();
                        for c in &cessions { ids.extend([c.from_faction_id, c.to_faction_id]); }
                        for r in &releases { ids.extend([r.suzerain_faction_id, r.protectorate_faction_id]); }
                        for p in &point_transfer { ids.extend([p.from_faction_id, p.to_faction_id]); }
                        if let Some((s,p)) = formed_protectorate { ids.extend([s,p]); }
                        ids.remove(&a);
                        ids.remove(&b);
                        let mut names = std::collections::HashMap::new();
                        if !ids.is_empty() {
                            let rows: Vec<(i64,String)> = sqlx::query_as(
                                "SELECT id,name FROM factions WHERE season_id=? AND id IN (SELECT value FROM json_each(?))")
                                .bind(season).bind(serde_json::json!(ids).to_string()).fetch_all(&mut **tx).await?;
                            names.extend(rows);
                        }
                        let fname_of = |fid: i64| -> String {
                            if fid == a {
                                left.clone()
                            } else if fid == b {
                                right.clone()
                            } else {
                                names.get(&fid).cloned().unwrap_or_else(|| format!("勢力#{fid}"))
                            }
                        };
                        let mut applied_parts = Vec::new();
                        for ces in &cessions {
                            if ces.ceded_cell_count == 0 {
                                continue;
                            }
                            let ces_payload = serde_json::json!({
                                "from_name": fname_of(ces.from_faction_id),
                                "to_name": fname_of(ces.to_faction_id),
                                "from_faction_id": ces.from_faction_id,
                                "to_faction_id": ces.to_faction_id,
                                "cell_count": ces.ceded_cell_count,
                                "core_count": ces.ceded_core_count,
                                "is_annexation": false,
                                "via_ceasefire": true,
                            });
                            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                                &mut **tx,
                                season,
                                ev_tick,
                                "cession",
                                Some(ces.from_faction_id),
                                Some(ces.to_faction_id),
                                &ces_payload,
                                &now,
                            )
                            .await?;
                            let hl = super::serialize_highlight_spans(&ces.ceded_spans);
                            let log_text = format!(
                                "停戦条件：領土割譲 「{}」→「{}」 {}マス{suffix}",
                                fname_of(ces.from_faction_id),
                                fname_of(ces.to_faction_id),
                                ces.ceded_cell_count
                            );
                            super::insert_player_log(
                                &mut **tx,
                                super::PlayerLogInput::new(
                                    season,
                                    0,
                                    "システム",
                                    ces.from_faction_id,
                                    "diplomacy",
                                    &log_text,
                                )
                                .with_visibility(visibility).with_target(ces.to_faction_id)
                                .with_cells(hl.as_deref()),
                            )
                            .await?;
                            applied_parts.push(format!(
                                "{}→{} {}マス割譲",
                                fname_of(ces.from_faction_id),
                                fname_of(ces.to_faction_id),
                                ces.ceded_cell_count
                            ));
                        }

                        for term in &parsed_terms {
                            use super::ceasefire_terms::CeasefireTerm;
                            match term {
                                CeasefireTerm::DisbandAlliance { faction_id, alliance_id, .. } => {
                                    // 署名時の名称は提案書に残し、履歴は実際の解散時点の名称で統一する。
                                    let alliance_name = super::ceasefire_terms::led_alliance(tx, season, *faction_id, *alliance_id).await?
                                        .ok_or_else(|| sqlx::Error::Protocol(super::ceasefire_terms::DISBAND_INVALID.into()))?;
                                    // 未参戦国も含め、解散直前の生存加盟国に解散の事実だけを届ける。
                                    let members: Vec<i64> = sqlx::query_scalar(
                                        "SELECT DISTINCT f.user_id FROM live_alliance_members m
                                         JOIN faction_members f ON f.faction_id=m.faction_id
                                         WHERE m.season_id=? AND m.alliance_id=? AND m.faction_id NOT IN (?,?)")
                                        .bind(season).bind(alliance_id).bind(a).bind(b).fetch_all(&mut **tx).await?;
                                    if !members.is_empty() {
                                        notices.push(Notice {
                                            war_ended: false, users: members, title: "同盟解散",
                                            body: format!("{prefix}所属していた同盟「{alliance_name}」が解散しました。"),
                                            pair: None, expired_offer: None, protectorate_changed: false, alliance_changed: false, ban_changed: false,
                                        });
                                    }
                                    sqlx::query("DELETE FROM alliance_members WHERE season_id=? AND alliance_id=?")
                                        .bind(season).bind(alliance_id).execute(&mut **tx).await?;
                                    super::timelapse_diplomacy::record_timelapse_event_in_tx(
                                        &mut **tx, season, ev_tick, "alliance_dissolved", Some(*faction_id), None,
                                        &serde_json::json!({"alliance_id": alliance_id, "name": alliance_name}), &now,
                                    ).await?;
                                    applied_parts.push(format!("{}が同盟「{}」を解散", fname_of(*faction_id), alliance_name));
                                }
                                CeasefireTerm::AllianceBan { faction_id, ticks } => {
                                    sqlx::query("INSERT INTO alliance_cooldowns(season_id,faction_id,remaining_ticks,ban_ticks)
                                        VALUES(?,?,0,?) ON CONFLICT(season_id,faction_id) DO UPDATE SET
                                        ban_ticks=max(ban_ticks,excluded.ban_ticks)")
                                        .bind(season).bind(faction_id).bind(ticks).execute(&mut **tx).await?;
                                    applied_parts.push(format!("{}の同盟加入・設立禁止（{} Tick）", fname_of(*faction_id), ticks));
                                }
                                _ => {}
                            }
                        }
                        let mut prot_changed = false;
                        let mut released_suzerains = Vec::new();
                        for rel in &releases {
                            let del_res = sqlx::query(
                                "DELETE FROM protectorates WHERE season_id=? AND suzerain_faction_id=? AND protectorate_faction_id=?",
                            )
                            .bind(season)
                            .bind(rel.suzerain_faction_id)
                            .bind(rel.protectorate_faction_id)
                            .execute(&mut **tx)
                            .await?;
                            if del_res.rows_affected() == 0 {
                                continue;
                            }
                            prot_changed = true;
                            released_suzerains.push(rel.suzerain_faction_id);
                            let suz_name = fname_of(rel.suzerain_faction_id);
                            let subject_name = names.get(&rel.protectorate_faction_id).unwrap_or(&rel.protectorate_name);
                            let end_payload = serde_json::json!({
                                "suzerain_faction_id": rel.suzerain_faction_id,
                                "protectorate_faction_id": rel.protectorate_faction_id,
                                "suzerain_name": suz_name,
                                "protectorate_name": subject_name,
                                "reason": "ceasefire_release",
                            });
                            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                                &mut **tx,
                                season,
                                ev_tick,
                                "protectorate_ended",
                                Some(rel.suzerain_faction_id),
                                Some(rel.protectorate_faction_id),
                                &end_payload,
                                &now,
                            )
                            .await?;
                            let rel_log = format!(
                                "停戦条件：保護解除 宗主「{suz_name}」／「{}」{suffix}",
                                subject_name
                            );
                            super::insert_player_log(
                                &mut **tx,
                                super::PlayerLogInput::new(
                                    season,
                                    0,
                                    "システム",
                                    rel.suzerain_faction_id,
                                    "diplomacy",
                                    &rel_log,
                                )
                                .with_visibility(visibility).with_target(rel.protectorate_faction_id),
                            )
                            .await?;
                            let prot_users: Vec<i64> = sqlx::query_scalar(
                                "SELECT user_id FROM faction_members WHERE faction_id=?",
                            )
                            .bind(rel.protectorate_faction_id)
                            .fetch_all(&mut **tx)
                            .await?;
                            if !prot_users.is_empty() {
                                notices.push(Notice {
                                    war_ended: false,
                                    users: prot_users,
                                    title: "保護国関係の解除",
                                    body: rel_log,
                                    pair: None,
                                    expired_offer: None,
                                    protectorate_changed: true, alliance_changed: false, ban_changed: false,
                                });
                            }
                            applied_parts.push(format!("{}の保護解除", subject_name));
                        }

                        if let Some((suz, prot)) = formed_protectorate {
                            let ins_res = sqlx::query(
                                "INSERT OR IGNORE INTO protectorates(season_id, suzerain_faction_id, protectorate_faction_id, created_at)
                                 VALUES(?, ?, ?, ?)",
                            )
                            .bind(season)
                            .bind(suz)
                            .bind(prot)
                            .bind(&now)
                            .execute(&mut **tx)
                            .await?;
                            if ins_res.rows_affected() == 0 {
                                // 同一関係が既に存在する場合のみ履行済みとみなし、不整合なら停戦だけ確定させない
                                let already_same: Option<i64> = sqlx::query_scalar(
                                    "SELECT 1 FROM protectorates WHERE season_id=? AND suzerain_faction_id=? AND protectorate_faction_id=?",
                                )
                                .bind(season)
                                .bind(suz)
                                .bind(prot)
                                .fetch_optional(&mut **tx)
                                .await?;
                                if already_same.is_none() {
                                    return Err(sqlx::Error::Protocol(format!(
                                        "停戦条件の保護国化適用に不整合が発生しました (suzerain={suz}, protectorate={prot})"
                                    )));
                                }
                            } else {
                                prot_changed = true;
                                sqlx::query(
                                    "DELETE FROM protectorate_proposals
                                     WHERE season_id = ?1
                                       AND (suzerain_faction_id = ?2 OR protectorate_faction_id = ?2
                                            OR protectorate_faction_id = ?3)",
                                )
                                .bind(season)
                                .bind(prot)
                                .bind(suz)
                                .execute(&mut **tx)
                                .await?;
                                sqlx::query(
                                    "DELETE FROM alliance_invites WHERE season_id = ? AND faction_id = ?",
                                )
                                .bind(season)
                                .bind(prot)
                                .execute(&mut **tx)
                                .await?;
                                sqlx::query(
                                    "DELETE FROM alliance_requests WHERE season_id = ? AND faction_id = ?",
                                )
                                .bind(season)
                                .bind(prot)
                                .execute(&mut **tx)
                                .await?;
                                let suz_name = fname_of(suz);
                                let prot_name = fname_of(prot);
                                let form_payload = serde_json::json!({
                                    "suzerain_faction_id": suz,
                                    "protectorate_faction_id": prot,
                                    "suzerain_name": suz_name,
                                    "protectorate_name": prot_name,
                                    "reason": "ceasefire",
                                });
                                super::timelapse_diplomacy::record_timelapse_event_in_tx(
                                    &mut **tx,
                                    season,
                                    ev_tick,
                                    "protectorate_formed",
                                    Some(suz),
                                    Some(prot),
                                    &form_payload,
                                    &now,
                                )
                                .await?;
                                let form_log = format!(
                                    "停戦条件：保護国化 「{prot_name}」→宗主「{suz_name}」{suffix}"
                                );
                                super::insert_player_log(
                                    &mut **tx,
                                    super::PlayerLogInput::new(
                                        season,
                                        0,
                                        "システム",
                                        suz,
                                        "diplomacy",
                                        &form_log,
                                    )
                                    .with_visibility(visibility).with_target(prot),
                                )
                                .await?;
                                applied_parts.push(format!("{suz_name}が{prot_name}を保護国化"));
                            }
                        }

                        // 同一条約内の保護国化を妨げないよう、解除側のクールダウンは保護国化後に付与する
                        if rules.protectorate_rejoin_cooldown_ticks > 0 {
                            for suz in released_suzerains {
                                sqlx::query(
                                    "INSERT OR REPLACE INTO protectorate_cooldowns(season_id, faction_id, remaining_ticks)
                                     VALUES(?, ?, ?)",
                                )
                                .bind(season)
                                .bind(suz)
                                .bind(rules.protectorate_rejoin_cooldown_ticks)
                                .execute(&mut **tx)
                                .await?;
                            }
                        }

                        for pt in point_transfer {
                            let point_unit = sqlx::query_scalar::<_, String>(
                                "SELECT value FROM game_settings WHERE key = 'point_unit'",
                            )
                            .fetch_optional(&mut **tx)
                            .await?
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| crate::state::DEFAULT_POINT_UNIT.to_string());
                            let deb = sqlx::query(
                                "UPDATE factions SET points = points - ? WHERE season_id = ? AND id = ? AND is_extinct = 0 AND points >= ?",
                            )
                            .bind(pt.amount)
                            .bind(season)
                            .bind(pt.from_faction_id)
                            .bind(pt.amount)
                            .execute(&mut **tx)
                            .await?;
                            if deb.rows_affected() != 1 {
                                return Err(sqlx::Error::Protocol(format!(
                                    "停戦条件のポイント移譲（減算）に不整合が発生しました (from={}, amount={})",
                                    pt.from_faction_id, pt.amount
                                )));
                            }
                            let cred = sqlx::query(
                                "UPDATE factions SET points = CASE WHEN points >= 9223372036854775807 - ? THEN 9223372036854775807 ELSE points + ? END WHERE season_id = ? AND id = ? AND is_extinct = 0",
                            )
                            .bind(pt.amount)
                            .bind(pt.amount)
                            .bind(season)
                            .bind(pt.to_faction_id)
                            .execute(&mut **tx)
                            .await?;
                            if cred.rows_affected() != 1 {
                                return Err(sqlx::Error::Protocol(format!(
                                    "停戦条件のポイント移譲（加算）に不整合が発生しました (to={}, amount={})",
                                    pt.to_faction_id, pt.amount
                                )));
                            }
                            let pt_log = format!(
                                "停戦条件：支払 「{}」→「{}」 {}{point_unit}{suffix}",
                                fname_of(pt.from_faction_id),
                                fname_of(pt.to_faction_id),
                                pt.amount
                            );
                            super::insert_player_log(
                                &mut **tx,
                                super::PlayerLogInput::new(
                                    season,
                                    0,
                                    "システム",
                                    pt.from_faction_id,
                                    "diplomacy",
                                    &pt_log,
                                )
                                .with_visibility(visibility).with_target(pt.to_faction_id),
                            )
                            .await?;
                            applied_parts.push(format!(
                                "{}→{} {}{point_unit}",
                                fname_of(pt.from_faction_id),
                                fname_of(pt.to_faction_id),
                                pt.amount
                            ));
                        }

                        let body = if applied_parts.is_empty() {
                            format!("{prefix}「{left}」↔「{right}」条件付き停戦発効")
                        } else {
                            format!(
                                "{prefix}「{left}」↔「{right}」条件付き停戦発効（{}）",
                                applied_parts.join("・")
                            )
                        };
                        super::insert_player_log(
                            &mut **tx,
                            super::PlayerLogInput::new(season, 0, "システム", a, "diplomacy", &body)
                                .with_visibility(visibility).with_target(b),
                        )
                        .await?;
                        let users = if private_terms {
                            let private: Vec<i64> = sqlx::query_scalar(
                                "SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (?,?)")
                                .bind(a).bind(b).fetch_all(&mut **tx).await?;
                            let signed: std::collections::HashSet<_> = private.iter().copied().collect();
                            let others: Vec<_> = users.into_iter().filter(|u| !signed.contains(u)).collect();
                            if !others.is_empty() {
                                notices.push(Notice {
                                    war_ended: false, users: others, title: "条件付き一括停戦発効",
                                    body: format!("{} 一括停戦発効", titles[&war]), pair: None, expired_offer: None,
                                    protectorate_changed: false, alliance_changed: false, ban_changed: false,
                                });
                            }
                            private
                        } else { users };
                        notices.push(Notice {
                            war_ended: true,
                            users,
                            title: if war > 0 { "条件付き一括停戦発効" } else { "条件付き停戦発効" },
                            body,
                            pair: (war == 0).then_some((fa, fb)),
                            expired_offer: None,
                            protectorate_changed: prot_changed,
                            ban_changed: parsed_terms.iter().any(|t| matches!(t, super::ceasefire_terms::CeasefireTerm::AllianceBan { .. })),
                            alliance_changed: parsed_terms.iter().any(|term| matches!(term,
                                super::ceasefire_terms::CeasefireTerm::DisbandAlliance { .. })),
                        });
                        continue;
                    }
                }
            }
        }
        let title = if active {
            let duration = i64::from(rules.ceasefire_duration_ticks);
            let now = super::now_rfc3339();
            if war > 0 {
                if !end_joint_scope(tx, season, war, duration, &now, ev_tick, Some((log_a,log_b)), signed_pairs.as_deref(), provisional).await? {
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
            format!("{}・{title}", titles[&war])
        } else {
            let (left, right): (String, String) = sqlx::query_as(
                "SELECT a.name,b.name FROM factions a,factions b WHERE a.id=? AND b.id=?",
            )
            .bind(a)
            .bind(b)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_else(|| (a.to_string(), b.to_string()));
            format!("「{left}」↔「{right}」{title}")
        };
        super::insert_player_log(
            &mut **tx,
            super::PlayerLogInput::new(season, 0, "システム", log_a, "diplomacy", &body)
                .with_target(log_b),
        )
        .await?;
        notices.push(Notice {
            war_ended: active,
            users,
            title,
            body,
            pair: (active && war == 0).then_some((a.min(b), a.max(b))),
            expired_offer: (!active && war == 0).then_some((a, b)),
            protectorate_changed: false, alliance_changed: false, ban_changed: false,
        });
    }
    for ((war,from,to), users) in invalid_users {
        let war_title = &titles[&war];
        super::insert_player_log(&mut **tx, super::PlayerLogInput::new(
            season, 0, "システム", from, "diplomacy", &format!("{war_title} 一括停戦不成立・交戦継続"),
        ).with_target(to)).await?;
        notify_failure(&mut **tx, &mut notices, users.into_iter().collect(), Some((from,to)), &format!("{war_title}・"),
            format!("{war_title} 一括停戦不成立・交戦継続（署名時の代表変更または陣営分裂）")).await?;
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

#[cfg(test)]
pub(crate) async fn end_joint_at_tick(
    db: &mut sqlx::SqliteConnection,
    season: i64,
    war: i64,
    ticks: i64,
    now: &str,
    ev_tick: i64,
) -> Result<bool, sqlx::Error> {
    end_joint_scope(db, season, war, ticks, now, ev_tick, None, None, &Default::default()).await
}

async fn end_joint_scope(
    db: &mut sqlx::SqliteConnection,
    season: i64,
    war: i64,
    ticks: i64,
    now: &str,
    ev_tick: i64,
    pair: Option<(i64,i64)>,
    signed_pairs: Option<&str>,
    provisional: &std::collections::HashSet<(i64, i64, i64)>,
) -> Result<bool, sqlx::Error> {
    let (a,b) = pair.unzip();
    // 脱退済み勢力との交戦を残し、参加者の侵攻指定だけを再評価する。
    let ids:Vec<i64>=sqlx::query_scalar("SELECT faction_a FROM war_joint WHERE war_id=?1 AND (?2 IS NULL OR (rep_a IN (?2,?3) AND rep_b IN (?2,?3))) AND (?4 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?4))) UNION SELECT faction_b FROM war_joint WHERE war_id=?1 AND (?2 IS NULL OR (rep_a IN (?2,?3) AND rep_b IN (?2,?3))) AND (?4 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?4)))")
        .bind(war).bind(a).bind(b).bind(signed_pairs).fetch_all(&mut *db).await?;
    // 現在も同じ席の署名済み待機だけを解消する。実交戦がなくても履行する。
    let resolved_waits = if let Some(pairs) = signed_pairs {
        sqlx::query("DELETE FROM war_wait WHERE war_id=?1 AND
            (min(attacker,defender),max(attacker,defender)) IN
            (SELECT value->>0,value->>1 FROM json_each(?2))")
            .bind(war).bind(pairs).execute(&mut *db).await?.rows_affected()
    } else { 0 };
    if ids.is_empty() {
        return Ok(resolved_waits > 0);
    }
    if ticks > 0 {
        sqlx::query(
            "INSERT INTO diplomacy_truces(season_id,faction_a,faction_b,remaining_ticks,started_at)
            SELECT ?,faction_a,faction_b,?,? FROM war_joint WHERE war_id=?4 AND (?5 IS NULL OR (rep_a IN (?5,?6) AND rep_b IN (?5,?6))) AND (?7 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?7)))
            ON CONFLICT(season_id,faction_a,faction_b) DO UPDATE SET
                remaining_ticks = MAX(remaining_ticks, excluded.remaining_ticks),
                started_at = excluded.started_at",
        )
        .bind(season)
        .bind(ticks)
        .bind(now)
        .bind(war).bind(a).bind(b).bind(signed_pairs)
        .execute(&mut *db)
        .await?;
    }
    // 未参戦席を残す場合も、合意済みの相手とはこの戦役で再戦しない。
    sqlx::query("INSERT OR IGNORE INTO closed_opponents
        SELECT m.war_id,m.fid,d.fid FROM war_roster m JOIN war_roster d
        ON d.war_id=m.war_id AND d.attacking!=m.attacking
        WHERE m.war_id=?1 AND NOT m.joined AND m.representative IN (?2,?3) AND d.representative IN (?2,?3)")
        .bind(war).bind(a).bind(b).execute(&mut *db).await?;
    // 脱退国の個別戦争が残っても、一括停戦で終了した陣営（攻撃側・防衛側とも）の未参戦招待は閉じる。
    sqlx::query(
        "DELETE FROM war_members
         WHERE war_id = ?1
           AND NOT joined
           AND NOT EXISTS (
             SELECT 1 FROM war_joint other JOIN alliance_members am ON am.id=war_members.seat
             JOIN war_roster r ON r.war_id=other.war_id AND r.alliance_id=am.alliance_id
               AND r.fid IN (other.faction_a,other.faction_b)
             WHERE other.war_id=?1 AND ?2 IS NOT NULL
               AND (other.rep_a NOT IN (?2,?3) OR other.rep_b NOT IN (?2,?3))
           )
           AND (
             attacking
             OR EXISTS (
               SELECT 1
               FROM war_roster j_mem
               JOIN war_joint j ON j.war_id = j_mem.war_id
                 AND j_mem.fid IN (j.faction_a, j.faction_b)
               WHERE j_mem.war_id = ?1
                 AND j_mem.attacking = war_members.attacking
                 AND j_mem.seat IS NOT NULL
                 AND EXISTS (
                   SELECT 1 FROM alliance_members am
                   WHERE am.id = war_members.seat
                     AND am.alliance_id = j_mem.alliance_id
                 )
             )
           )",
    )
    .bind(war).bind(a).bind(b)
    .execute(&mut *db)
    .await?;
    // 脱退国の個別戦が残っていても、一括停戦で終了する陣営同士の自動参戦待ちは同じTXで削除する。
    sqlx::query(
        "DELETE FROM war_wait
         WHERE war_id = ?1
           AND (?4 IS NULL OR (min(attacker,defender),max(attacker,defender)) IN
               (SELECT value->>0,value->>1 FROM json_each(?4)))
           AND EXISTS (
             SELECT 1
             FROM war_roster a
             JOIN war_roster d ON d.war_id = a.war_id AND d.fid = war_wait.defender
             JOIN war_joint j ON j.war_id = ?1 AND (?2 IS NULL OR (rep_a IN (?2,?3) AND rep_b IN (?2,?3))) AND (?4 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?4)))
             WHERE a.war_id = ?1
               AND a.fid = war_wait.attacker
               AND a.representative IS NOT NULL
               AND d.representative IS NOT NULL
               AND (a.seat IS NULL OR a.alliance_id IS NOT NULL)
               AND (d.seat IS NULL OR d.alliance_id IS NOT NULL)
               AND (a.alliance_id IS NOT NULL OR d.alliance_id IS NOT NULL)
               AND (
                 (a.representative = j.rep_a AND d.representative = j.rep_b)
                 OR (a.representative = j.rep_b AND d.representative = j.rep_a)
               )
           )",
    )
    .bind(war).bind(a).bind(b).bind(signed_pairs)
    .execute(&mut *db)
    .await?;
    // 残りの参戦待ちは archive_war が攻撃国ごとに削除し、脱退国との正当な個別待機は残す。
    let ended_rows: Vec<(i64, i64, Option<i64>, i64, i64, Option<i64>)> = sqlx::query_as(
        "DELETE FROM diplomacy_wars WHERE war_id=?1 AND (faction_a,faction_b) IN
        (SELECT faction_a,faction_b FROM war_joint WHERE war_id=?1 AND (?2 IS NULL OR (rep_a IN (?2,?3) AND rep_b IN (?2,?3))) AND (?4 IS NULL OR (faction_a,faction_b) IN (SELECT value->>0,value->>1 FROM json_each(?4))))
        RETURNING faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, war_id",
    )
    .bind(war).bind(a).bind(b).bind(signed_pairs)
    .fetch_all(&mut *db)
    .await?;
    if !ended_rows.is_empty() {
        for (ea, eb, attacker, a_cap, b_cap, wid) in ended_rows {
            // 同一TX内で消えた仮参戦は不可侵再付与だけを残し、開始のない終戦を録画しない。
            if provisional.contains(&(war, ea, eb)) { continue; }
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

#[cfg(test)]
mod late_alliance_tests {
    use crate::db::wars::{self, sync_alliance};

    #[tokio::test]
    async fn late_ally_does_not_reopen_ex_member_front() {
        let pool = crate::db::init_memory_db().await.unwrap();
        let mut db = pool.acquire().await.unwrap();
        for sql in [
            "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'X',1)",
            "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
             SELECT value,1,value,value,value,'2026' FROM json_each('[1,2,3,4,5,6]')",
            "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,4),(1,1,6)",
            "INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at) VALUES(1,3,2,'2026')",
        ] { sqlx::query(sql).execute(&mut *db).await.unwrap(); }
        let war = wars::declare(&mut db, 1, 1, 2, "2026").await.unwrap();
        assert!(wars::join_invited(&mut db, 1, war, 4, "2026").await.unwrap());
        sqlx::query("DELETE FROM alliance_members WHERE faction_id=4").execute(&mut *db).await.unwrap();
        assert!(super::end_joint_scope(&mut db,1,war,0,"2027",1,Some((1,3)),
            Some("[[1,3]]"),&Default::default()).await.unwrap());
        sqlx::query("INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,5)")
            .execute(&mut *db).await.unwrap();
        sync_alliance(&mut db, 1, Some(1), "2027", 1).await.unwrap();
        for fid in [5,6] {
            assert_eq!(wars::preview_join_opponents(&mut db, 1, war, fid).await.unwrap(), (vec![2],vec![]));
        }
        assert!(wars::join_invited(&mut db, 1, war, 5, "2027").await.unwrap());
        let pairs = wars::load_pairs(&mut *db, 1).await.unwrap();
        assert!(pairs.contains(&(2,5)) && pairs.contains(&(3,4)) && !pairs.contains(&(3,5)));
    }
}

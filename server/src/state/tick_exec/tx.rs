use super::super::*;

pub(super) type EncircledVictimInfo = (u16, u16, String, usize, Vec<[u16; 2]>, Vec<i64>);

impl AppState {
    /// トランザクション内で定期AP補充を一括反映する
    pub(super) async fn apply_tick_ap_refills_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        ap_gains: &[(i64, i64)],
        eff_max_ap: i64,
        eff_refill_min: i64,
        eff_refill_max: i64,
    ) -> Result<(), String> {
        if !ap_gains.is_empty() {
            let all_uniform = eff_refill_min >= eff_refill_max
                && ap_gains.iter().all(|&(_, gain)| gain == eff_refill_min);
            if all_uniform {
                // 固定値補充時もティック開始時点の対象ユーザーのみ更新し、処理中の新規登録への即時補充を防ぐ
                for chunk in ap_gains.chunks(200) {
                    let mut sql = String::from(
                        "UPDATE users SET ap = MAX(ap, MIN(?, ap + ?)) WHERE id IN (",
                    );
                    for (i, _) in chunk.iter().enumerate() {
                        if i > 0 {
                            sql.push(',');
                        }
                        sql.push('?');
                    }
                    sql.push(')');
                    let mut q = sqlx::query(&sql).bind(eff_max_ap).bind(eff_refill_min);
                    for &(uid, _) in chunk {
                        q = q.bind(uid);
                    }
                    q.execute(&mut **tx)
                        .await
                        .map_err(|e| format!("AP一括更新失敗: {}", e))?;
                }
            } else {
                // ランダム補充時は自動塗りシミュレーションと値を揃えるため 200 件単位の CASE バッチ UPDATE で反映する
                for chunk in ap_gains.chunks(200) {
                    let mut sql = String::from("UPDATE users SET ap = CASE id");
                    for _ in chunk {
                        sql.push_str(" WHEN ? THEN MAX(ap, MIN(?, ap + ?))");
                    }
                    sql.push_str(" ELSE ap END WHERE id IN (");
                    for (i, _) in chunk.iter().enumerate() {
                        if i > 0 {
                            sql.push(',');
                        }
                        sql.push('?');
                    }
                    sql.push(')');
                    let mut q = sqlx::query(&sql);
                    for &(uid, gain) in chunk {
                        q = q.bind(uid).bind(eff_max_ap).bind(gain);
                    }
                    for &(uid, _) in chunk {
                        q = q.bind(uid);
                    }
                    q.execute(&mut **tx)
                        .await
                        .map_err(|e| format!("AP一括更新失敗: {}", e))?;
                }
            }
        }

        Ok(())
    }

    /// 自動塗りのAP消費・初期中核消費・行動ログ・戦争奪取数を同じTXに保存する
    pub(in crate::state) async fn persist_auto_paint_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        auto_sim: &AutoPaintSimulation,
        faction_names: &HashMap<u16, String>,
        extinct_fid_set: &HashSet<i64>,
    ) -> Result<(), String> {
        let ap_deductions: Vec<(i64, i64)> = auto_sim.user_updates.iter()
            .filter(|u| u.used_ap > 0)
            .map(|u| (u.uid, u.used_ap))
            .collect();
        for chunk in ap_deductions.chunks(200) {
            let mut sql = String::from("UPDATE users SET ap = CASE id");
            for _ in chunk {
                sql.push_str(" WHEN ? THEN MAX(0, ap - ?)");
            }
            sql.push_str(" ELSE ap END WHERE id IN (");
            for (i, _) in chunk.iter().enumerate() {
                if i > 0 {
                    sql.push(',');
                }
                sql.push('?');
            }
            sql.push(')');
            let mut q = sqlx::query(&sql);
            for &(uid, used_ap) in chunk {
                q = q.bind(uid).bind(used_ap);
            }
            for &(uid, _) in chunk {
                q = q.bind(uid);
            }
            q.execute(&mut **tx)
                .await
                .map_err(|e| format!("自動塗りAP更新失敗: {}", e))?;
        }

        let increments: Vec<_> = auto_sim.core_increments.iter()
            .filter_map(|(&fid, &inc)| (!extinct_fid_set.contains(&fid)).then_some((fid, inc)))
            .collect();
        for batch in increments.chunks(200) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new("WITH changes(fid,inc) AS (");
            q.push_values(batch, |mut row, &(fid, inc)| {
                row.push_bind(fid).push_bind(inc);
            });
            q.push(") UPDATE factions SET initial_core_used=initial_core_used+changes.inc
                    FROM changes WHERE factions.id=changes.fid");
            q.build().execute(&mut **tx).await
                .map_err(|e| format!("自動塗り中核更新失敗: {e}"))?;
        }

        record_auto_paint_logs_tx(tx, season_id, &auto_sim.user_updates, faction_names).await?;
        apply_auto_paint_war_captures_in_tx(
            tx,
            season_id,
            &auto_sim.user_updates,
        )
        .await?;
        Ok(())
    }

    /// 単一 TX 内で包囲陥落の戦争奪取数・行動ログ・被害勢力メンバー通知対象を記録する
    pub(super) async fn record_encirclement_captures_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        capture_details: &[crate::tick::EncirclementCaptureBatch],
        faction_names: &HashMap<u16, String>,
        extinct_fid_set: &HashSet<i64>,
    ) -> Result<Vec<EncircledVictimInfo>, String> {
        let mut encircled_victim_infos = Vec::new();
        for batch in capture_details {
            let victim_i64 = i64::from(batch.victim_faction_id);
            let capturer_i64 = i64::from(batch.capturing_faction_id);
            let count = batch.coords.len();
            if count == 0 {
                continue;
            }
            {
                increment_war_captures_in_tx(
                    tx,
                    season_id,
                    batch.capturing_faction_id,
                    batch.victim_faction_id,
                    count as i64,
                )
                .await
                .map_err(|e| format!("包囲陥落の戦争奪取数更新失敗: {}", e))?;
            }
            let victim_name = faction_names
                .get(&batch.victim_faction_id)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", batch.victim_faction_id));
            let capturer_name = faction_names
                .get(&batch.capturing_faction_id)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", batch.capturing_faction_id));
            let summary = format!(
                "包囲制圧：「{}」が「{}」{}マス獲得",
                capturer_name, victim_name, count
            );
            let span_coords: Vec<(u16, u16)> = batch.coords.iter().map(|&[x, y]| (x, y)).collect();
            let spans = crate::db::compress_cells_to_spans(&span_coords);
            let highlight_json = crate::db::serialize_highlight_spans(&spans);
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    capturer_i64,
                    "war",
                    &summary,
                )
                .with_target(victim_i64)
                .with_cells(highlight_json.as_deref()),
            )
            .await
            .map_err(|e| format!("包囲陥落ログ記録失敗: {}", e))?;

            if !extinct_fid_set.contains(&victim_i64) {
                match sqlx::query_scalar::<_, i64>(
                    "SELECT user_id FROM faction_members WHERE faction_id = ?",
                )
                .bind(victim_i64)
                .fetch_all(&mut **tx)
                .await
                {
                    Ok(uids) if !uids.is_empty() => {
                        encircled_victim_infos.push((
                            batch.victim_faction_id,
                            batch.capturing_faction_id,
                            capturer_name,
                            count,
                            batch.coords.clone(),
                            uids,
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        return Err(format!("包囲陥落通知のメンバー取得失敗 ({victim_i64}): {e}"));
                    }
                }
            }
        }
        Ok(encircled_victim_infos)
    }

    /// 単一 TX 内で滅亡勢力のメンバー一覧を退避した上で解散・行動ログ記録を行う
    pub(super) async fn dissolve_extinct_factions_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        newly_extinct_logs: &[(i64, String, u16, &'static str)],
        faction_names: &HashMap<u16, String>,
        tick_number: i64,
    ) -> Result<HashMap<i64, Vec<i64>>, String> {
        let mut extinct_member_uids: HashMap<i64, Vec<i64>> = HashMap::new();
        for (fid, fname, attacker_fid, reason) in newly_extinct_logs {
            match sqlx::query_scalar::<_, i64>(
                "SELECT user_id FROM faction_members WHERE faction_id = ?",
            )
            .bind(*fid)
            .fetch_all(&mut **tx)
            .await
            {
                Ok(uids) => {
                    if !uids.is_empty() {
                        extinct_member_uids.insert(*fid, uids);
                    }
                }
                Err(e) => {
                    return Err(format!("滅亡勢力メンバー取得失敗 ({fid}): {e}"));
                }
            }
            crate::db::dissolve_faction_in_tx_at_tick(tx, season_id, *fid, tick_number)
                .await
                .map_err(|e| format!("滅亡勢力解散処理失敗: {}", e))?;
            let attacker_name = (*attacker_fid > 0).then(|| {
                faction_names
                    .get(attacker_fid)
                    .cloned()
                    .unwrap_or_else(|| format!("勢力#{}", attacker_fid))
            });
            let summary = crate::db::format_faction_extinction_summary(
                fname,
                attacker_name.as_deref(),
                reason,
            );
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(season_id, 0, "システム", *fid, "faction", &summary)
                    .with_target(*attacker_fid as i64),
            )
            .await
            .map_err(|e| format!("行動ログ記録失敗: {}", e))?;
        }
        Ok(extinct_member_uids)
    }

    /// 単一 TX 内で補給切れによる空き地化の行動ログを記録する
    pub(super) async fn record_supply_cut_abandons_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        abandon_details: &[crate::tick::SupplyCutAbandonBatch],
        faction_names: &HashMap<u16, String>,
    ) -> Result<(), String> {
        for batch in abandon_details {
            let count = batch.coords.len();
            if count == 0 {
                continue;
            }
            let owner_i64 = i64::from(batch.owner_faction_id);
            let owner_name = faction_names
                .get(&batch.owner_faction_id)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", batch.owner_faction_id));
            let summary = format!(
                "補給切れ：「{}」の孤立 {}マス消滅",
                owner_name, count
            );
            let span_coords: Vec<(u16, u16)> = batch.coords.iter().map(|&[x, y]| (x, y)).collect();
            let spans = crate::db::compress_cells_to_spans(&span_coords);
            let highlight_json = crate::db::serialize_highlight_spans(&spans);
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(season_id, 0, "システム", owner_i64, "faction", &summary)
                    .with_cells(highlight_json.as_deref()),
            )
            .await
            .map_err(|e| format!("補給切れ消滅ログ記録失敗: {}", e))?;
        }
        Ok(())
    }

    /// 単一 TX 内で保護国純利益移転の行動ログを記録する
    pub(super) async fn record_protectorate_transfers_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        transfers: &[(u16, u16, i64)],
        faction_names: &HashMap<u16, String>,
        point_unit: &str,
    ) -> Result<(), String> {
        for &(suz_fid, prot_fid, amount) in transfers {
            if amount <= 0 {
                continue;
            }
            let suz_name = faction_names
                .get(&suz_fid)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", suz_fid));
            let prot_name = faction_names
                .get(&prot_fid)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", prot_fid));
            let summary = format!(
                "保護国決算：「{}」→「{}」 {}{}",
                prot_name, suz_name, amount, point_unit
            );
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    i64::from(prot_fid),
                    "faction",
                    &summary,
                )
                .with_target(i64::from(suz_fid)),
            )
            .await
            .map_err(|e| format!("保護国ポイント移転ログ記録失敗: {}", e))?;
        }
        Ok(())
    }

    /// 単一 TX 内で滅亡報酬獲得の行動ログを記録する
    pub(super) async fn record_extinction_loot_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        loots: &[(u16, u16, i64)],
        faction_names: &HashMap<u16, String>,
        extinct_fid_set: &HashSet<i64>,
        point_unit: &str,
    ) -> Result<(), String> {
        for &(victim_fid, attacker_fid, loot) in loots {
            let att_i64 = i64::from(attacker_fid);
            if loot <= 0 || attacker_fid == 0 || extinct_fid_set.contains(&att_i64) {
                continue;
            }
            let victim_name = faction_names
                .get(&victim_fid)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", victim_fid));
            let attacker_name = faction_names
                .get(&attacker_fid)
                .cloned()
                .unwrap_or_else(|| format!("勢力#{}", attacker_fid));
            let summary = format!(
                "滅亡報酬：「{}」が「{}」から {}{} 獲得",
                attacker_name, victim_name, loot, point_unit
            );
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(season_id, 0, "システム", att_i64, "faction", &summary)
                    .with_target(i64::from(victim_fid)),
            )
            .await
            .map_err(|e| format!("滅亡報酬ログ記録失敗: {}", e))?;
        }
        Ok(())
    }

    /// 停戦・保護・クールダウン残Tick減算とティック進行ログを同一トランザクションへ書き込む
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn advance_tick_cooldowns_and_logs_in_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        season_id: i64,
        faction_names: &HashMap<u16, String>,
        ap_cfg: &ApConfig,
        was_boost: bool,
        next_boost: bool,
        promoted_cores: usize,
        expired_old_cores: usize,
        encircled_captures: usize,
        supply_cut_abandons: usize,
        settled: bool,
        is_manual: bool,
        next_tick_num: u32,
    ) -> Result<
        (
            Vec<(i64, i64, String, String, Vec<i64>, Option<crate::db::wars::Resumption>)>,
            Vec<(i64, String, Vec<i64>)>,
            i64,
        ),
        String,
    > {
        let mut expired_truce_infos = Vec::new();
        let mut expired_protection_infos = Vec::new();

        // 停戦期間（diplomacy_truces）の残り Tick 減算および満了処理（滅亡勢力解散後に実行）
        let expired_truce_rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT faction_a, faction_b FROM diplomacy_truces WHERE season_id = ? AND remaining_ticks <= 1 ORDER BY faction_a ASC, faction_b ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| format!("満了停戦期間取得失敗: {}", e))?;
        sqlx::query("DELETE FROM diplomacy_truces WHERE season_id = ? AND remaining_ticks <= 1")
            .bind(season_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("満了停戦期間削除失敗: {}", e))?;
        sqlx::query(
            "UPDATE diplomacy_truces SET remaining_ticks = remaining_ticks - 1 WHERE season_id = ?",
        )
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("停戦期間減算失敗: {}", e))?;

        sqlx::query("DELETE FROM alliance_cooldowns WHERE season_id=? AND remaining_ticks<=1")
            .bind(season_id).execute(&mut **tx).await.map_err(|e| format!("同盟再加盟待機解除失敗: {e}"))?;
        sqlx::query("UPDATE alliance_cooldowns SET remaining_ticks=remaining_ticks-1 WHERE season_id=?")
            .bind(season_id).execute(&mut **tx).await.map_err(|e| format!("同盟再加盟待機更新失敗: {e}"))?;
        sqlx::query("DELETE FROM protectorate_cooldowns WHERE season_id=? AND remaining_ticks<=1")
            .bind(season_id).execute(&mut **tx).await.map_err(|e| format!("保護国再締結待機解除失敗: {e}"))?;
        sqlx::query("UPDATE protectorate_cooldowns SET remaining_ticks=remaining_ticks-1 WHERE season_id=?")
            .bind(season_id).execute(&mut **tx).await.map_err(|e| format!("保護国再締結待機更新失敗: {e}"))?;

        let clock_ticks: i64 =
            sqlx::query_scalar("UPDATE membership_clock SET ticks = ticks + 1 WHERE id = 1 RETURNING ticks")
                .fetch_one(&mut **tx)
                .await
                .map_err(|e| format!("所属期間の更新失敗: {e}"))?;

        // 勢力設立・同一勢力参加申請インターバルの残り Tick 減算および満了削除
        sqlx::query(
            "DELETE FROM faction_create_cooldowns WHERE season_id = ? AND remaining_ticks <= 1",
        )
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("満了勢力設立インターバル削除失敗: {}", e))?;
        sqlx::query(
            "UPDATE faction_create_cooldowns SET remaining_ticks = remaining_ticks - 1 WHERE season_id = ?",
        )
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("勢力設立インターバル減算失敗: {}", e))?;

        // 期限切れの同一勢力参加申請禁止レコードを定期掃除する
        let now_unix = chrono::Utc::now().timestamp();
        sqlx::query(
            "DELETE FROM faction_join_request_cooldowns WHERE season_id = ? AND expires_at_unix <= ?",
        )
        .bind(season_id)
        .bind(now_unix)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("満了参加申請インターバル削除失敗: {}", e))?;

        for (fa, fb) in expired_truce_rows {
            let resumed=crate::db::wars::resume_detail(tx,season_id,fa,fb,i64::from(next_tick_num)).await.map_err(|e|format!("防衛参戦失敗: {e}"))?;
            let truce_ev_now = now_rfc3339();
            let truce_ev_tick = i64::from(next_tick_num);
            let truce_payload = serde_json::json!({
                "a": fa,
                "b": fb,
                "resumed_war": resumed.is_some(),
                "defender": resumed.map(|r| r.defender),
                "joining": resumed.is_some_and(|r|r.joining),
            });
            crate::db::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                truce_ev_tick,
                "truce_expired",
                Some(fa),
                Some(fb),
                &truce_payload,
                &truce_ev_now,
            )
            .await
            .map_err(|e| format!("タイムラプス不可侵満了イベント記録失敗: {e}"))?;
            let name_a = u16::try_from(fa)
                .ok()
                .and_then(|id| faction_names.get(&id).cloned())
                .unwrap_or_else(|| format!("勢力#{}", fa));
            let name_b = u16::try_from(fb)
                .ok()
                .and_then(|id| faction_names.get(&id).cloned())
                .unwrap_or_else(|| format!("勢力#{}", fb));
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    resumed.map_or(fa, |r| r.defender),
                    "diplomacy",
                    &format!("「{}」↔「{}」停戦満了", name_a, name_b),
                )
                .with_target(resumed.map_or(fb, |r| r.attacker)),
            )
            .await
            .map_err(|e| format!("停戦満了ログ記録失敗: {}", e))?;
            let member_uids: Vec<i64> = sqlx::query_scalar(
                "SELECT DISTINCT user_id FROM faction_members WHERE faction_id IN (?, ?)",
            )
            .bind(fa)
            .bind(fb)
            .fetch_all(&mut **tx)
            .await
            .map_err(|e| format!("停戦満了通知対象メンバー取得失敗: {}", e))?;
            expired_truce_infos.push((fa, fb, name_a, name_b, member_uids, resumed));
        }

        // 設立後保護期間（protection_remaining_ticks）および AP配布クールダウン（ap_grant_cooldown_ticks）の減算と満了処理（滅亡勢力解散後に実行）
        let expired_protection_rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, name FROM factions WHERE season_id = ? AND protection_remaining_ticks > 0 AND protection_remaining_ticks <= 1 ORDER BY id ASC",
        )
        .bind(season_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| format!("満了保護期間勢力取得失敗: {}", e))?;
        sqlx::query(
            "UPDATE factions SET protection_remaining_ticks = MAX(0, protection_remaining_ticks - 1) WHERE season_id = ? AND protection_remaining_ticks > 0",
        )
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("保護期間減算失敗: {}", e))?;
        sqlx::query(
            "UPDATE factions SET ap_grant_cooldown_ticks = MAX(0, ap_grant_cooldown_ticks - 1) WHERE season_id = ? AND ap_grant_cooldown_ticks > 0",
        )
        .bind(season_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("AP配布クールダウン減算失敗: {}", e))?;

        for (fid, fname) in expired_protection_rows {
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    fid,
                    "faction",
                    &format!("「{}」設立保護終了", fname),
                ),
            )
            .await
            .map_err(|e| format!("保護期間満了ログ記録失敗: {}", e))?;
            let member_uids: Vec<i64> =
                sqlx::query_scalar("SELECT user_id FROM faction_members WHERE faction_id = ?")
                    .bind(fid)
                    .fetch_all(&mut **tx)
                    .await
                    .map_err(|e| format!("保護期間満了通知対象メンバー取得失敗: {}", e))?;
            expired_protection_infos.push((fid, fname, member_uids));
        }

        let should_log_endgame_boost = !was_boost && next_boost;
        if should_log_endgame_boost {
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    season_id,
                    0,
                    "システム",
                    0,
                    "system",
                    &ap_cfg.endgame_boost_log_summary(),
                ),
            )
            .await
            .map_err(|e| format!("行動ログ記録失敗: {}", e))?;
        }

        let mut tick_notes: Vec<String> = Vec::new();
        if promoted_cores > 0 {
            tick_notes.push(format!("自然中核化{}マス", promoted_cores));
        }
        if expired_old_cores > 0 {
            tick_notes.push(format!("旧中核消滅{}マス", expired_old_cores));
        }
        if encircled_captures > 0 {
            tick_notes.push(format!("包囲陥落{}マス", encircled_captures));
        }
        if supply_cut_abandons > 0 {
            tick_notes.push(format!("補給切れ消滅{}マス", supply_cut_abandons));
        }
        if settled {
            tick_notes.push("ポイント決算実施".to_string());
        }
        let tick_actor = if is_manual { "管理者" } else { "システム" };
        let tick_summary = if tick_notes.is_empty() {
            format!("T#{} 完了", next_tick_num)
        } else {
            format!(
                "T#{} 完了（{}）",
                next_tick_num,
                tick_notes.join(" / ")
            )
        };
        insert_player_log(
            &mut **tx,
            PlayerLogInput::new(season_id, 0, tick_actor, 0, "system", &tick_summary),
        )
        .await
        .map_err(|e| format!("行動ログ記録失敗: {}", e))?;

        Ok((expired_truce_infos, expired_protection_infos, clock_ticks))
    }
}

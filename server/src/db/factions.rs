use super::now_rfc3339;

/// タイムラプス再生用に勢力ID・名前・色の履歴をトランザクション内で登録・更新する
pub async fn upsert_faction_history_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    name: &str,
    color_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT OR REPLACE INTO faction_history (season_id, faction_id, name, color_id)
        VALUES (?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(name)
    .bind(color_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// 勢力を完全解散し、メンバーの無所属化・外交・参加申請等の関連レコードをトランザクション内で削除する
/// 消滅・解散する勢力に紐づく未処理の要対応通知（割譲提案・停戦提案・自勢力メンバー宛て通知）を同一 TX 内で既読化する
async fn mark_dissolved_faction_notifications_read_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ? AND is_read = 0 AND action_kind = 'cession_offer'
          AND action_target_id IN (
            SELECT id FROM cession_proposals
            WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ? AND is_read = 0
          AND action_kind IN ('ceasefire_offer', 'point_request')
          AND action_target_id = ?
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ? AND is_read = 0 AND action_kind = 'point_request' AND action_target_id = ?
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ? AND is_read = 0
          AND action_kind IN ('join_request', 'ceasefire_offer', 'cession_offer', 'point_request')
          AND user_id IN (SELECT user_id FROM faction_members WHERE faction_id = ?)
        "#,
    )
    .bind(season_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

/// 停戦等による戦争終了後に、両勢力メンバーの自動塗り方針を整合させる
/// - 相手勢力を侵攻指定していたユーザーはランダム (0) へクリアする
/// - 残存戦争が 0 件になった勢力の「侵攻」ユーザーはデフォルトへ戻す（防衛の国境指定は維持する）
pub async fn reconcile_auto_paint_after_war_end_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_a: i64,
    faction_b: i64,
) -> Result<(), sqlx::Error> {
    reconcile_auto_paint_for_factions_in_tx(tx, season_id, &[faction_a, faction_b]).await
}

/// 勢力の解散・滅亡・併合により diplomacy_wars が削除された後に、全ユーザーの自動塗り方針・対象勢力指定を整合させる
async fn reconcile_auto_paint_after_faction_removed_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    removed_faction_id: i64,
    former_war_opponents: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE users SET
            auto_paint_strategy_faction_id = 0,
            auto_paint_versions = json_set(
                CASE WHEN json_valid(auto_paint_versions) THEN auto_paint_versions ELSE '{}' END,
                '$.version',
                COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1,
                '$.strategy_faction_id',
                COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1
            )
         WHERE auto_paint_strategy_faction_id = ?",
    )
    .bind(removed_faction_id)
    .execute(&mut **tx)
    .await?;

    reconcile_auto_paint_for_factions_in_tx(tx, season_id, former_war_opponents).await
}

/// 戦争終結・勢力消滅後に各勢力の残存戦争数を数え、所属メンバーの侵攻対象・方針を整合させる
pub(crate) async fn reconcile_auto_paint_for_factions_in_tx(
    db: &mut sqlx::SqliteConnection,
    season_id: i64,
    faction_ids: &[i64],
) -> Result<(), sqlx::Error> {
    for &fid in faction_ids {
        sqlx::query(
            "WITH remaining AS (
                SELECT faction_a, faction_b FROM diplomacy_wars
                WHERE season_id=?1 AND (faction_a=?2 OR faction_b=?2)
            )
            UPDATE users SET
                auto_paint_strategy_faction_id=0,
                auto_paint_strategy=CASE WHEN EXISTS(SELECT 1 FROM remaining) THEN 'invade' ELSE 'default' END,
                auto_paint_versions=json_set(
                    CASE WHEN json_valid(auto_paint_versions) THEN auto_paint_versions ELSE '{}' END,
                    '$.version',
                    COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1,
                    '$.strategy',
                    CASE
                        WHEN NOT EXISTS(SELECT 1 FROM remaining)
                            THEN COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1
                        ELSE COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.strategy') END, 0)
                    END,
                    '$.strategy_faction_id',
                    CASE
                        WHEN auto_paint_strategy_faction_id!=0
                            THEN COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1
                        ELSE COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.strategy_faction_id') END, 0)
                    END
                )
            WHERE faction_id=?2 AND auto_paint_strategy='invade' AND (
                NOT EXISTS(SELECT 1 FROM remaining) OR
                (auto_paint_strategy_faction_id!=0 AND (
                    (SELECT count(*) FROM remaining)<=1 OR
                    NOT EXISTS(
                        SELECT 1 FROM remaining WHERE faction_a=users.auto_paint_strategy_faction_id
                        OR faction_b=users.auto_paint_strategy_faction_id))))",
        )
        .bind(season_id).bind(fid).execute(&mut *db).await?;
    }
    Ok(())
}

async fn prepare_removed_faction_history_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
) -> Result<(), sqlx::Error> {
    mark_dissolved_faction_notifications_read_in_tx(tx, season_id, faction_id).await?;
    // タイムラプスや行動ログ表示用に消滅直前の勢力名・色を履歴へ保持する
    sqlx::query(
        r#"
        INSERT OR REPLACE INTO faction_history (season_id, faction_id, name, color_id)
        SELECT season_id, id, name, color_id FROM factions WHERE id = ? AND season_id = ?
        "#,
    )
    .bind(faction_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum RemovalReason {
    Extinct,
    Dissolved,
    AdminDeleted,
    LeaderDeleted,
    Annexed,
}

impl RemovalReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Extinct => "extinct",
            Self::Dissolved => "dissolved",
            Self::AdminDeleted => "admin_deleted",
            Self::LeaderDeleted => "leader_deleted",
            Self::Annexed => "annexed",
        }
    }
}

async fn cleanup_removed_faction_relations_in_tx(
    reason: RemovalReason,
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    ev_tick: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM faction_members WHERE faction_id = ?")
        .bind(faction_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM faction_join_requests WHERE faction_id = ?")
        .bind(faction_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM faction_join_request_cooldowns WHERE season_id = ? AND faction_id = ?")
        .bind(season_id)
        .bind(faction_id)
        .execute(&mut **tx)
        .await?;
    let former_war_opponents: Vec<i64> = sqlx::query_scalar(
        "SELECT CASE WHEN faction_a = ? THEN faction_b ELSE faction_a END FROM diplomacy_wars WHERE season_id = ? AND (faction_a = ? OR faction_b = ?)",
    )
    .bind(faction_id)
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .fetch_all(&mut **tx)
    .await?;
    let ended_wars: Vec<(i64, i64, Option<i64>, i64, i64, Option<i64>)> = sqlx::query_as(
        "DELETE FROM diplomacy_wars WHERE season_id = ? AND (faction_a = ? OR faction_b = ?)
         RETURNING faction_a, faction_b, attacker_faction_id, faction_a_captures, faction_b_captures, war_id",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .fetch_all(&mut **tx)
    .await?;
    if !ended_wars.is_empty() {
        let now = super::now_rfc3339();
        for (ea, eb, attacker, a_cap, b_cap, wid) in ended_wars {
            let payload = serde_json::json!({
                "a": ea,
                "b": eb,
                "attacker": attacker,
                "war_id": wid,
                "a_captures": a_cap,
                "b_captures": b_cap,
                "reason": reason.as_str(),
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                ev_tick,
                "war_ended",
                Some(ea),
                Some(eb),
                &payload,
                &now,
            )
            .await?;
        }
    }
    reconcile_auto_paint_after_faction_removed_in_tx(
        tx,
        season_id,
        faction_id,
        &former_war_opponents,
    )
    .await?;
    sqlx::query(
        "DELETE FROM ceasefire_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM diplomacy_truces WHERE season_id = ? AND (faction_a = ? OR faction_b = ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM cession_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM point_transfer_proposals WHERE season_id = ? AND (from_faction_id = ? OR to_faction_id = ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;
    // 勢力削除トリガーで同盟員・空同盟が消える前に、滅亡/併合による同盟離脱・解散イベントを記録する
    let alliance_membership: Option<(i64, String)> = sqlx::query_as(
        "SELECT a.id, a.name
         FROM alliance_members m
         JOIN alliances a ON a.id = m.alliance_id
         WHERE m.season_id = ? AND m.faction_id = ?",
    )
    .bind(season_id)
    .bind(faction_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((alliance_id, alliance_name)) = alliance_membership {
        let other_members: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM alliance_members WHERE alliance_id = ? AND faction_id != ?",
        )
        .bind(alliance_id)
        .bind(faction_id)
        .fetch_one(&mut **tx)
        .await?;
        let now = super::now_rfc3339();
        let left_payload = serde_json::json!({
            "alliance_id": alliance_id,
            "name": alliance_name,
            "faction_id": faction_id,
            "reason": "extinct",
        });
        super::timelapse_diplomacy::record_timelapse_event_in_tx(
            &mut **tx,
            season_id,
            ev_tick,
            "alliance_left",
            Some(faction_id),
            None,
            &left_payload,
            &now,
        )
        .await?;
        if other_members == 0 {
            let disband_payload = serde_json::json!({
                "alliance_id": alliance_id,
                "name": alliance_name,
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                ev_tick,
                "alliance_dissolved",
                Some(faction_id),
                None,
                &disband_payload,
                &now,
            )
            .await?;
        }
    }

    // 勢力削除トリガーで保護国関係が消える前に、滅亡/併合による保護国終了イベントを記録する
    let ended_protectorates: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id
         FROM protectorates
         WHERE season_id = ? AND (suzerain_faction_id = ? OR protectorate_faction_id = ?)",
    )
    .bind(season_id)
    .bind(faction_id)
    .bind(faction_id)
    .fetch_all(&mut **tx)
    .await?;
    if !ended_protectorates.is_empty() {
        let now = super::now_rfc3339();
        for (suzerain_id, protectorate_id) in ended_protectorates {
            let payload = serde_json::json!({
                "suzerain_faction_id": suzerain_id,
                "protectorate_faction_id": protectorate_id,
                "reason": reason.as_str(),
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                &mut **tx,
                season_id,
                ev_tick,
                "protectorate_ended",
                Some(suzerain_id),
                Some(protectorate_id),
                &payload,
                &now,
            )
            .await?;
        }
    }

    sqlx::query("DELETE FROM factions WHERE id = ? AND season_id = ?")
        .bind(faction_id)
        .bind(season_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// 勢力を滅亡・解散させ、所属や外交・自動塗り関連レコードを一括クリーンアップする
#[cfg(test)]
pub async fn dissolve_faction_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
) -> Result<(), sqlx::Error> {
    let ev_tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut **tx, season_id).await;
    dissolve_faction_in_tx_at_tick(tx, season_id, faction_id, ev_tick).await
}

pub async fn dissolve_faction_in_tx_at_tick(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    ev_tick: i64,
) -> Result<(), sqlx::Error> {
    remove_faction_at_tick(tx, season_id, faction_id, ev_tick, RemovalReason::Extinct).await
}

pub(crate) async fn remove_faction_at_tick(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    faction_id: i64,
    ev_tick: i64,
    reason: RemovalReason,
) -> Result<(), sqlx::Error> {
    prepare_removed_faction_history_in_tx(tx, season_id, faction_id).await?;
    sqlx::query(concat!(
        "UPDATE users SET faction_id = 0, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_sql!(),
        " WHERE faction_id = ?"
    ))
    .bind(faction_id)
    .execute(&mut **tx)
    .await?;
    cleanup_removed_faction_relations_in_tx(reason, tx, season_id, faction_id, ev_tick).await
}

/// 併合（全領土割譲）のトランザクション処理結果
pub struct AnnexFactionResult {
    pub transferred_member_uids: Vec<i64>,
    pub cleared_applicant_uids: Vec<i64>,
    /// 吸収元勢力から受取勢力へそのまま引き継いだ勢力ポイント（負債時は負値）
    pub transferred_points: i64,
}

/// 割譲元勢力を受取勢力へ併合し、全メンバーを一般メンバーとして移籍・旧勢力を消滅させる
#[cfg(test)]
pub async fn annex_faction_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    from_faction_id: i64,
    to_faction_id: i64,
) -> Result<AnnexFactionResult, sqlx::Error> {
    let ev_tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(&mut **tx, season_id).await;
    annex_faction_in_tx_at_tick(tx, season_id, from_faction_id, to_faction_id, ev_tick).await
}

pub async fn annex_faction_in_tx_at_tick(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    from_faction_id: i64,
    to_faction_id: i64,
    ev_tick: i64,
) -> Result<AnnexFactionResult, sqlx::Error> {
    // 残高が0でも滅亡確定済み・存在しない受取勢力への併合は成立させない
    let recipient_alive: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM factions WHERE id = ? AND season_id = ? AND is_extinct = 0",
    )
    .bind(to_faction_id)
    .bind(season_id)
    .fetch_optional(&mut **tx)
    .await?;
    if recipient_alive.is_none() {
        return Err(sqlx::Error::RowNotFound);
    }

    prepare_removed_faction_history_in_tx(tx, season_id, from_faction_id).await?;

    let transferred_member_uids: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM faction_members WHERE faction_id = ? ORDER BY joined_at ASC, user_id ASC",
    )
    .bind(from_faction_id)
    .fetch_all(&mut **tx)
    .await?;

    let cleared_applicant_uids: Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM faction_join_requests WHERE faction_id = ? AND invalidated_reason IS NULL",
    )
    .bind(from_faction_id)
    .fetch_all(&mut **tx)
    .await?;

    // 自動塗りターゲットの勢力外領域干渉を防ぐためリセットしつつ受取勢力へ所属変更する
    let now = now_rfc3339();
    // users.faction_id 更新前に吸収元メンバー全体へ集合 SQL で一括反映し、N+1 によるロック長時間化を防ぐ
    sqlx::query(
        "DELETE FROM faction_join_requests WHERE user_id IN (SELECT id FROM users WHERE faction_id = ?)",
    )
    .bind(from_faction_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        r#"
        INSERT OR IGNORE INTO faction_members
        (faction_id, user_id, is_vice_leader, joined_at)
        SELECT ?, id, 0, ? FROM users WHERE faction_id = ?
        "#,
    )
    .bind(to_faction_id)
    .bind(&now)
    .bind(from_faction_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(concat!(
        "UPDATE users SET faction_id = ?, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
        crate::db::bump_auto_paint_versions_sql!(),
        " WHERE faction_id = ?"
    ))
    .bind(to_faction_id)
    .bind(from_faction_id)
    .execute(&mut **tx)
    .await?;

    let transferred_points: i64 = sqlx::query_scalar(
        "SELECT points FROM factions WHERE id = ? AND season_id = ?",
    )
    .bind(from_faction_id)
    .bind(season_id)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(0);

    if transferred_points != 0 && from_faction_id != to_faction_id {
        // 併合では負債（負値）も含めてそのまま受取勢力の残高へ加算する（i64 飽和）
        let updated = sqlx::query(
            "UPDATE factions SET points = CASE \
                WHEN ? > 0 THEN CASE WHEN points >= 9223372036854775807 - ? THEN 9223372036854775807 ELSE points + ? END \
                WHEN ? = -9223372036854775808 THEN CASE WHEN points <= 0 THEN -9223372036854775808 ELSE points + ? END \
                ELSE CASE WHEN points <= -9223372036854775808 - ? THEN -9223372036854775808 ELSE points + ? END \
             END \
             WHERE id = ? AND season_id = ? AND is_extinct = 0",
        )
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(transferred_points)
        .bind(to_faction_id)
        .bind(season_id)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
    }

    cleanup_removed_faction_relations_in_tx(RemovalReason::Annexed, tx, season_id, from_faction_id, ev_tick).await?;

    Ok(AnnexFactionResult {
        transferred_member_uids,
        cleared_applicant_uids,
        transferred_points,
    })
}

/// 2勢力間の戦争キーを (small, large) に正規化
#[inline]
pub fn war_pair(a: u16, b: u16) -> (i64, i64) {
    if a < b {
        (a as i64, b as i64)
    } else {
        (b as i64, a as i64)
    }
}

/// 戦争中の2勢力間で `capturer_fid` が `victim_fid` から `count` マス奪取したことを diplomacy_wars に加算する
pub async fn increment_war_captures_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    capturer_fid: u16,
    victim_fid: u16,
    count: i64,
) -> Result<(), sqlx::Error> {
    if capturer_fid == 0 || victim_fid == 0 || capturer_fid == victim_fid || count <= 0 {
        return Ok(());
    }
    let (fa, fb) = war_pair(capturer_fid, victim_fid);
    let sql = if (capturer_fid as i64) == fa {
        "UPDATE diplomacy_wars SET faction_a_captures = faction_a_captures + ? WHERE season_id = ? AND faction_a = ? AND faction_b = ?"
    } else {
        "UPDATE diplomacy_wars SET faction_b_captures = faction_b_captures + ? WHERE season_id = ? AND faction_a = ? AND faction_b = ?"
    };
    sqlx::query(sql)
        .bind(count)
        .bind(season_id)
        .bind(fa)
        .bind(fb)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn war_end_records_removal_cause_and_final_score() {
    for cause in [RemovalReason::Extinct, RemovalReason::Dissolved, RemovalReason::AdminDeleted,
        RemovalReason::LeaderDeleted, RemovalReason::Annexed] {
        let pool = super::init_memory_db().await.unwrap();
        let mut tx = super::begin_immediate(&pool).await.unwrap();
        sqlx::query("INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at)
            VALUES(1,1,'A',1,1,'2026'),(2,1,'B',2,2,'2026'),(3,1,'C',3,3,'2026')")
            .execute(&mut *tx).await.unwrap();
        super::wars::declare(&mut tx, 1, 1, 2, "2026").await.unwrap();
        sqlx::query("UPDATE diplomacy_wars SET faction_a_captures=7").execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO protectorates(season_id,suzerain_faction_id,protectorate_faction_id,created_at)
                     VALUES(1,3,2,'2026')").execute(&mut *tx).await.unwrap();
        match cause {
            RemovalReason::Annexed => { annex_faction_in_tx_at_tick(&mut tx, 1, 2, 3, 8).await.unwrap(); }
            RemovalReason::Extinct => dissolve_faction_in_tx_at_tick(&mut tx, 1, 2, 8).await.unwrap(),
            _ => remove_faction_at_tick(&mut tx, 1, 2, 8, cause).await.unwrap(),
        }
        let rows: Vec<(String, i64)> = sqlx::query_as("SELECT payload_json->>'$.reason',payload_json->>'$.a_captures'
            FROM timelapse_events WHERE kind='war_ended'").fetch_all(&mut *tx).await.unwrap();
        assert_eq!(rows, [(cause.as_str().to_owned(), 7)]);
        let reason: String = sqlx::query_scalar("SELECT payload_json->>'$.reason'
            FROM timelapse_events WHERE kind='protectorate_ended'").fetch_one(&mut *tx).await.unwrap();
        assert_eq!(reason, cause.as_str());
    }
}

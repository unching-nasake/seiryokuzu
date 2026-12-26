use super::board::{
    replace_encirclement_in_tx, save_chunks_in_tx, save_development_chunks_in_tx,
    save_painter_chunks_in_tx,
};
use super::{begin_immediate, now_rfc3339};
use crate::board::Board;
use sqlx::{Row, SqlitePool};


type ValidFactionMap = std::collections::HashMap<u16, (i64, i64, i64, i64, i64)>;

struct BoardScanRepairResult {
    real_stats: std::collections::HashMap<u16, (i64, i64)>,
    ghost_diffs: Vec<(u16, u16, crate::board::Cell)>,
    painter_repairs: Vec<(u16, u16, u32)>,
    dev_repairs: Vec<(u16, u16, u8)>,
    saved_cids: Vec<usize>,
    saved_painter_cids: Vec<usize>,
    saved_dev_cids: Vec<usize>,
}

/// 起動時に盤面セルと DB（ユーザー所属・勢力メンバー・参加申請・勢力統計・幽霊領土）の整合性を単一トランザクションで修復する
pub async fn reconcile_board_and_db_on_startup(
    pool: &SqlitePool,
    season_id: i64,
    board: &mut Board,
    ap_config: &crate::state::ApConfig,
) -> Result<(), String> {
    let mut tx = begin_immediate(pool)
        .await
        .map_err(|e| format!("起動時整合性リカバリTX開始失敗: {}", e))?;

    // 1. 現シーズンの有効勢力一覧を取得
    let valid_factions = load_valid_factions(&mut tx, season_id).await?;
    // 2. 現シーズン有効勢力外に所属しているユーザーの所属・AP をリセット
    reset_invalid_user_memberships(&mut tx, season_id, ap_config).await?;
    // 3. 孤立した faction_members / faction_join_requests を削除
    cleanup_orphaned_membership_records(&mut tx, season_id).await?;
    // 3c. 不正 factions.leader_user_id の修復
    repair_invalid_faction_leaders(&mut tx, season_id).await?;
    // 4. 盤面走査と海マス破損・幽霊領土・無効旧中核履歴の検出・修復
    let scan = scan_and_repair_board_cells(&mut tx, season_id, board, &valid_factions).await?;
    // 5. DB の勢力統計と盤面実集計のズレを修復する
    repair_faction_board_stats(&mut tx, &valid_factions, &scan.real_stats).await?;
    // 滅亡フラグの復旧確定後に整理し、支援・上納・不可侵・締結に同じ関係を公開する。
    cleanup_orphaned_diplomacy_records(&mut tx, season_id).await?;
    // 6. 幽霊領土修復・無効勢力削除と矛盾する包囲経過状態を掃除する
    cleanup_stale_encirclement_db(&mut tx, season_id, board, &valid_factions, &scan.ghost_diffs).await?;

    let BoardScanRepairResult {
        ghost_diffs,
        painter_repairs,
        dev_repairs,
        saved_cids,
        saved_painter_cids,
        saved_dev_cids,
        ..
    } = scan;

    tx.commit()
        .await
        .map_err(|e| format!("起動時整合性リカバリTXコミット失敗: {}", e))?;

    if !ghost_diffs.is_empty() {
        board.apply_cell_diffs_in_place(&ghost_diffs);
        board.mark_index_dirty_ids(&saved_cids);
        board.clear_chunk_dirty_ids(&saved_cids);
    }
    if !painter_repairs.is_empty() {
        board.apply_painter_diffs_in_place(&painter_repairs, &saved_painter_cids);
    }
    if !dev_repairs.is_empty() {
        board.apply_development_diffs_in_place(&dev_repairs, &saved_dev_cids);
    }
    board.cell_encirclement.retain(|&idx, &mut enc| {
        let c = board.cells[idx];
        enc.owner_faction_id != 0
            && enc.ticks > 0
            && c.is_land()
            && c.faction_id == enc.owner_faction_id
            && !c.is_core()
            && valid_factions.contains_key(&enc.owner_faction_id)
    });
    board.clear_encirclement_cleared_cells();

    Ok(())
}

async fn load_valid_factions(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<ValidFactionMap, String> {
    let faction_rows = sqlx::query(
        "SELECT id, territory_count, core_count, is_extinct, ever_had_territory FROM factions WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("起動時勢力一覧取得失敗: {}", e))?;

    let max_faction_id = i64::from(crate::board::MAX_FACTION_ID);
    let mut valid_factions: std::collections::HashMap<u16, (i64, i64, i64, i64, i64)> =
        std::collections::HashMap::with_capacity(faction_rows.len());
    for row in faction_rows {
        let fid_i64: i64 = row
            .try_get("id")
            .map_err(|e| format!("起動時勢力ID読込失敗 (season_id={season_id}): {e}"))?;
        if !(1..=max_faction_id).contains(&fid_i64) {
            return Err(format!(
                "現シーズン ({season_id}) に有効範囲外 (1..={max_faction_id}) の勢力ID ({fid_i64}) が存在するため起動を中断します（破損DBの可能性があります）"
            ));
        }
        let fid_u16 = fid_i64 as u16;
        valid_factions.insert(
            fid_u16,
            (
                fid_i64,
                row.try_get("territory_count")
                    .map_err(|e| format!("起動時勢力領土数読込失敗 (faction_id={fid_i64}): {e}"))?,
                row.try_get("core_count")
                    .map_err(|e| format!("起動時勢力中核数読込失敗 (faction_id={fid_i64}): {e}"))?,
                row.try_get("is_extinct")
                    .map_err(|e| format!("起動時勢力滅亡状態読込失敗 (faction_id={fid_i64}): {e}"))?,
                row.try_get("ever_had_territory")
                    .map_err(|e| format!("起動時勢力入植履歴読込失敗 (faction_id={fid_i64}): {e}"))?,
            ),
        );
    }

    Ok(valid_factions)
}

async fn reset_invalid_user_memberships(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    ap_config: &crate::state::ApConfig,
) -> Result<(), String> {
    let inconsistent_user_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM users WHERE faction_id != 0 AND faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)",
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("起動時ユーザー整合性確認失敗: {}", e))?;
    if !inconsistent_user_ids.is_empty() {
        let updates: Vec<(i64, i64)> = inconsistent_user_ids
            .into_iter()
            .map(|uid| (uid, ap_config.initial_ap_clamped()))
            .collect();
        let count = updates.len();
        for (uid, init_ap) in updates {
            sqlx::query(concat!(
                "UPDATE users SET faction_id = 0, ap = ?, auto_paint_enabled = 0, auto_paint_mode = 'all', auto_paint_targets = '{}', auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0, auto_paint_versions = ",
                crate::db::bump_auto_paint_versions_sql!(),
                " WHERE id = ?"
            ))
            .bind(init_ap)
            .bind(uid)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("起動時ユーザー整合性回復失敗: {}", e))?;
        }
        tracing::warn!(
            "起動時整合性リカバリ: 不整合ユーザーの所属・AP をリセットしました ({} 件)",
            count
        );
    }

    Ok(())
}

async fn cleanup_orphaned_membership_records(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<(), String> {
    let orphan_members = sqlx::query(
        r#"
        DELETE FROM faction_members
        WHERE user_id NOT IN (SELECT id FROM users)
           OR faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
           OR user_id IN (SELECT id FROM users WHERE faction_id != faction_members.faction_id)
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立勢力メンバー削除失敗: {}", e))?
    .rows_affected();
    if orphan_members > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立した faction_members を削除しました ({} 件)",
            orphan_members
        );
    }

    let orphan_requests = sqlx::query(
        r#"
        DELETE FROM faction_join_requests
        WHERE user_id NOT IN (SELECT id FROM users)
           OR faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立参加申請削除失敗: {}", e))?
    .rows_affected();
    if orphan_requests > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立した faction_join_requests を削除しました ({} 件)",
            orphan_requests
        );
    }

    let orphan_create_cooldowns = sqlx::query(
        r#"
        DELETE FROM faction_create_cooldowns
        WHERE season_id = ?
          AND user_id NOT IN (SELECT id FROM users)
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立勢力設立インターバル削除失敗: {}", e))?
    .rows_affected();
    if orphan_create_cooldowns > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立した faction_create_cooldowns を削除しました ({} 件)",
            orphan_create_cooldowns
        );
    }

    let orphan_join_request_cooldowns = sqlx::query(
        r#"
        DELETE FROM faction_join_request_cooldowns
        WHERE season_id = ?
          AND (
              user_id NOT IN (SELECT id FROM users)
              OR faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立参加申請インターバル削除失敗: {}", e))?
    .rows_affected();
    if orphan_join_request_cooldowns > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立した faction_join_request_cooldowns を削除しました ({} 件)",
            orphan_join_request_cooldowns
        );
    }

    // 3b. 片方向メンバー欠損補完（users.faction_id が有効勢力を指しているのに faction_members が欠落している場合）
    let missing_member_rows = sqlx::query(
        r#"
        SELECT u.id AS user_id, u.faction_id
        FROM users u
        JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
        WHERE u.faction_id != 0
          AND NOT EXISTS (
              SELECT 1 FROM faction_members fm
              WHERE fm.faction_id = u.faction_id AND fm.user_id = u.id
          )
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("起動時欠損勢力メンバー確認失敗: {}", e))?;
    if !missing_member_rows.is_empty() {
        let now_mem = now_rfc3339();
        let mut inserted = 0usize;
        for row in missing_member_rows {
            let uid: i64 = row.get("user_id");
            let fid: i64 = row.get("faction_id");
            let res = sqlx::query(
                r#"
                INSERT OR IGNORE INTO faction_members
                (faction_id, user_id, is_vice_leader, joined_at)
                VALUES (?, ?, 0, ?)
                "#,
            )
            .bind(fid)
            .bind(uid)
            .bind(&now_mem)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("起動時欠損勢力メンバー補完失敗: {}", e))?;
            inserted += res.rows_affected() as usize;
        }
        if inserted > 0 {
            tracing::warn!(
                "起動時整合性リカバリ: 欠損していた faction_members を補完しました ({} 件)",
                inserted
            );
        }
    }

    Ok(())
}

async fn repair_invalid_faction_leaders(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<(), String> {
    let invalid_leader_fids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT f.id
        FROM factions f
        WHERE f.season_id = ?
          AND (
              (
                  f.leader_user_id != 0
                  AND NOT EXISTS (
                      SELECT 1 FROM faction_members fm
                      WHERE fm.faction_id = f.id AND fm.user_id = f.leader_user_id
                  )
              )
              OR (
                  f.leader_user_id = 0
                  AND EXISTS (
                      SELECT 1 FROM faction_members fm
                      WHERE fm.faction_id = f.id
                  )
              )
          )
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("起動時不正リーダー確認失敗: {}", e))?;
    if !invalid_leader_fids.is_empty() {
        let count = invalid_leader_fids.len();
        for fid in invalid_leader_fids {
            let next_uid: Option<i64> = sqlx::query_scalar(
                "SELECT user_id FROM faction_members WHERE faction_id = ? ORDER BY is_vice_leader DESC, joined_at ASC LIMIT 1",
            )
            .bind(fid)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|e| format!("起動時次期リーダー検索失敗: {}", e))?;
            if let Some(new_leader_uid) = next_uid {
                sqlx::query("UPDATE factions SET leader_user_id = ? WHERE id = ?")
                    .bind(new_leader_uid)
                    .bind(fid)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| format!("起動時リーダー移譲失敗: {}", e))?;
                sqlx::query(
                    "UPDATE faction_members SET is_vice_leader = 0 WHERE faction_id = ? AND user_id = ?",
                )
                .bind(fid)
                .bind(new_leader_uid)
                .execute(&mut **tx)
                .await
                .map_err(|e| format!("起動時新リーダー権限更新失敗: {}", e))?;
            } else {
                sqlx::query("UPDATE factions SET leader_user_id = 0, join_policy = 0 WHERE id = ?")
                    .bind(fid)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| format!("起動時無人勢力リーダー解除失敗: {}", e))?;
                sqlx::query("DELETE FROM faction_join_requests WHERE faction_id = ?")
                    .bind(fid)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| format!("起動時無人勢力申請削除失敗: {}", e))?;
                sqlx::query(
                    "DELETE FROM faction_join_request_cooldowns WHERE season_id = ? AND faction_id = ?",
                )
                .bind(season_id)
                .bind(fid)
                .execute(&mut **tx)
                .await
                .map_err(|e| format!("起動時無人勢力申請インターバル削除失敗: {}", e))?;
            }
        }
        tracing::warn!(
            "起動時整合性リカバリ: 不正な factions.leader_user_id を修復しました ({} 件)",
            count
        );
    }

    Ok(())
}

async fn cleanup_orphaned_diplomacy_records(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
) -> Result<(), String> {
    // 当事者が揃う実在の関係だけを記録し、孤児行は後続の整理に任せる。
    let ended: Vec<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT s.id,p.id,s.name,p.name FROM protectorates r
         JOIN factions s ON s.season_id=r.season_id AND s.id=r.suzerain_faction_id
         JOIN factions p ON p.season_id=r.season_id AND p.id=r.protectorate_faction_id
         WHERE r.season_id=? AND (s.is_extinct OR p.is_extinct) ORDER BY r.id",
    ).bind(season_id).fetch_all(&mut **tx).await.map_err(|e| e.to_string())?;
    if !ended.is_empty() {
        let tick = super::timelapse_diplomacy::current_or_latest_tick_in_tx(tx, season_id).await;
        let now = super::now_rfc3339();
        for (s, p, suzerain, subject) in ended {
            let payload = serde_json::json!({
                "suzerain_faction_id": s, "protectorate_faction_id": p,
                "suzerain_name": suzerain, "protectorate_name": subject, "reason": "extinct",
            });
            super::timelapse_diplomacy::record_timelapse_event_in_tx(
                tx, season_id, tick, "protectorate_ended", Some(s), Some(p), &payload, &now,
            ).await.map_err(|e| format!("復旧時の保護国終了記録失敗: {e}"))?;
        }
    }
    let orphan_wars = sqlx::query(
        r#"
        DELETE FROM diplomacy_wars
        WHERE season_id = ?
          AND (
              faction_a NOT IN (SELECT id FROM factions WHERE season_id = ?)
              OR faction_b NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立戦争レコード削除失敗: {}", e))?
    .rows_affected();
    // 同盟員の削除で空同盟と招待はトリガーでも削除される。
    // 開戦時の勢力が消滅しても他の交戦ペアが残る共同戦争は維持する。
    for sql in [
        "DELETE FROM alliance_members WHERE season_id = ?1 AND (
            NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = alliance_members.faction_id)
            OR NOT EXISTS (SELECT 1 FROM alliances WHERE season_id = ?1 AND id = alliance_members.alliance_id))",
        "DELETE FROM alliances WHERE season_id = ?1 AND NOT EXISTS (
            SELECT 1 FROM alliance_members WHERE alliance_id = alliances.id)",
        "DELETE FROM alliance_requests AS r WHERE season_id = ?1 AND (
            NOT EXISTS (SELECT 1 FROM factions WHERE season_id=?1 AND id=r.faction_id)
            OR NOT EXISTS (SELECT 1 FROM alliances a JOIN alliance_members m ON m.alliance_id=a.id
                JOIN factions f ON f.id=m.faction_id AND f.season_id=a.season_id AND f.is_extinct=0
                WHERE a.season_id=?1 AND a.id=r.alliance_id)
            OR EXISTS (SELECT 1 FROM alliance_members WHERE season_id=?1 AND faction_id=r.faction_id)
            OR EXISTS (SELECT 1 FROM alliance_invites WHERE alliance_id=r.alliance_id AND faction_id=r.faction_id))",
        "DELETE FROM alliance_invites WHERE season_id = ?1 AND (
            NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = alliance_invites.faction_id)
            OR NOT EXISTS (SELECT 1 FROM alliances a JOIN alliance_members m ON m.alliance_id=a.id
                JOIN factions f ON f.id=m.faction_id AND f.season_id=a.season_id AND f.is_extinct=0
                WHERE a.season_id=?1 AND a.id=alliance_invites.alliance_id))",
        "DELETE FROM protectorates WHERE season_id = ?1 AND (
            NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = protectorates.suzerain_faction_id AND is_extinct = 0)
            OR NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = protectorates.protectorate_faction_id AND is_extinct = 0))",
        "DELETE FROM protectorate_proposals WHERE season_id = ?1 AND (
            NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = protectorate_proposals.suzerain_faction_id AND is_extinct = 0)
            OR NOT EXISTS (SELECT 1 FROM factions WHERE season_id = ?1 AND id = protectorate_proposals.protectorate_faction_id AND is_extinct = 0)
            OR EXISTS (SELECT 1 FROM protectorates p WHERE p.season_id = ?1 AND p.protectorate_faction_id = protectorate_proposals.protectorate_faction_id))",
        "DELETE FROM protectorate_cooldowns WHERE season_id = ?1 AND NOT EXISTS (
            SELECT 1 FROM factions WHERE season_id = ?1 AND id = protectorate_cooldowns.faction_id)",
        "DELETE FROM campaigns WHERE season_id = ?1 AND NOT EXISTS (
            SELECT 1 FROM diplomacy_wars WHERE season_id = ?1 AND war_id = campaigns.id)",
    ] {
        sqlx::query(sql)
            .bind(season_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("起動時の同盟・共同戦争整合性修復失敗: {e}"))?;
    }
    let orphan_proposals = sqlx::query(
        r#"
        DELETE FROM ceasefire_proposals
        WHERE season_id = ?
          AND (
              from_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
              OR to_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立停戦提案削除失敗: {}", e))?
    .rows_affected();
    let orphan_schedules = sqlx::query(
        r#"
        DELETE FROM ceasefire_schedules
        WHERE season_id = ?
          AND war_id = 0
          AND (
              sender NOT IN (SELECT id FROM factions WHERE season_id = ?)
              OR recipient NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立停戦予定削除失敗: {}", e))?
    .rows_affected();
    let orphan_truces = sqlx::query(
        r#"
        DELETE FROM diplomacy_truces
        WHERE season_id = ?
          AND (
              faction_a NOT IN (SELECT id FROM factions WHERE season_id = ?)
              OR faction_b NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立停戦期間削除失敗: {}", e))?
    .rows_affected();
    let orphan_cessions = sqlx::query(
        r#"
        DELETE FROM cession_proposals
        WHERE season_id = ?
          AND (
              from_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
              OR to_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立割譲提案削除失敗: {}", e))?
    .rows_affected();
    let orphan_point_requests = sqlx::query(
        r#"
        DELETE FROM point_transfer_proposals
        WHERE season_id = ?
          AND (
              from_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ? AND is_extinct = 0)
              OR to_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ? AND is_extinct = 0)
          )
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立ポイント要求削除失敗: {}", e))?
    .rows_affected();
    if orphan_wars > 0
        || orphan_proposals > 0
        || orphan_schedules > 0
        || orphan_truces > 0
        || orphan_cessions > 0
        || orphan_point_requests > 0
    {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立した外交レコードを削除しました (wars={}, proposals={}, schedules={}, truces={}, cessions={}, point_requests={})",
            orphan_wars,
            orphan_proposals,
            orphan_schedules,
            orphan_truces,
            orphan_cessions,
            orphan_point_requests
        );
    }

    // 3e. 自動塗り方針・対象勢力指定の整合性を修復する
    // 非交戦時は無効な標的も方針と同時に解除し、1人の版を二重に進めない。
    let reset_no_war_invade = sqlx::query(
        r#"
        UPDATE users
        SET auto_paint_strategy = 'default', auto_paint_strategy_faction_id = 0,
            auto_paint_versions = json_set(
                CASE WHEN json_valid(auto_paint_versions) THEN auto_paint_versions ELSE '{}' END,
                '$.version', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1,
                '$.strategy', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1,
                '$.strategy_faction_id', CASE WHEN auto_paint_strategy_faction_id != 0
                    THEN COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1
                    ELSE COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.strategy_faction_id') END, 0)
                END
            )
        WHERE auto_paint_strategy = 'invade'
          AND (
              faction_id = 0
              OR NOT EXISTS (
                  SELECT 1 FROM diplomacy_wars w
                  WHERE w.season_id = ?
                    AND (w.faction_a = users.faction_id OR w.faction_b = users.faction_id)
              )
          )
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時自動塗り侵攻方針修復失敗: {}", e))?
    .rows_affected();

    // 以下は標的だけを解除する。条件は固定 SQL で、シーズン ID はバインドする。
    macro_rules! clear_target {
        ($condition:literal $(,)?) => { concat!(r#"
        UPDATE users
        SET auto_paint_strategy_faction_id = 0,
            auto_paint_versions = json_set(
                CASE WHEN json_valid(auto_paint_versions) THEN auto_paint_versions ELSE '{}' END,
                '$.version', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1,
                '$.strategy_faction_id', COALESCE(CASE WHEN json_valid(auto_paint_versions) THEN json_extract(auto_paint_versions, '$.version') END, 0) + 1
            )"#, $condition) };
    }
    let cleared_invalid_target = sqlx::query(clear_target!(
        r#"
        WHERE auto_paint_strategy_faction_id != 0
          AND (
              auto_paint_strategy_faction_id = faction_id
              OR auto_paint_strategy_faction_id NOT IN (SELECT id FROM factions WHERE season_id = ?)
          )
        "#,
    ))
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時自動塗り方針対象修復失敗: {}", e))?
    .rows_affected();

    let cleared_nonwar_invade_target = sqlx::query(clear_target!(
        r#"
        WHERE auto_paint_strategy = 'invade'
          AND auto_paint_strategy_faction_id != 0
          AND NOT EXISTS (
              SELECT 1 FROM diplomacy_wars w
              WHERE w.season_id = ?
                AND (
                    (w.faction_a = users.faction_id AND w.faction_b = users.auto_paint_strategy_faction_id)
                    OR (w.faction_b = users.faction_id AND w.faction_a = users.auto_paint_strategy_faction_id)
                )
          )
        "#,
    ))
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時自動塗り侵攻先修復失敗: {}", e))?
    .rows_affected();

    let normalized_single_war_invade_target = sqlx::query(clear_target!(
        r#"
        WHERE auto_paint_strategy = 'invade'
          AND auto_paint_strategy_faction_id != 0
          AND faction_id != 0
          AND (
              SELECT COUNT(*) FROM diplomacy_wars w
              WHERE w.season_id = ?
                AND (w.faction_a = users.faction_id OR w.faction_b = users.faction_id)
          ) = 1
        "#,
    ))
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時単一戦争侵攻先正規化失敗: {}", e))?
    .rows_affected();

    if cleared_invalid_target > 0
        || reset_no_war_invade > 0
        || cleared_nonwar_invade_target > 0
        || normalized_single_war_invade_target > 0
    {
        tracing::warn!(
            "起動時整合性リカバリ: 自動塗り方針の不整合を修復しました (invalid_target={}, no_war_invade={}, nonwar_invade_target={}, single_war_invade_target={})",
            cleared_invalid_target,
            reset_no_war_invade,
            cleared_nonwar_invade_target,
            normalized_single_war_invade_target
        );
    }

    // 3f. 削除済み・失効済みの申請/提案や権限喪失者に残留した未読要対応通知を既読化する
    let repaired_action_notifications = sqlx::query(
        r#"
        UPDATE user_notifications
        SET is_read = 1
        WHERE season_id = ?
          AND is_read = 0
          AND action_kind IN ('join_request', 'ceasefire_offer', 'cession_offer', 'point_request')
          AND NOT (
              (
                  action_kind = 'join_request'
                  AND action_target_id IS NOT NULL
                  AND EXISTS (
                      SELECT 1
                      FROM faction_join_requests jr
                      JOIN factions f ON f.id = jr.faction_id
                      WHERE f.season_id = user_notifications.season_id
                        AND jr.user_id = user_notifications.action_target_id
                        AND jr.invalidated_reason IS NULL
                        AND (
                            f.leader_user_id = user_notifications.user_id
                            OR EXISTS (
                                SELECT 1 FROM faction_members fm
                                WHERE fm.faction_id = f.id
                                  AND fm.user_id = user_notifications.user_id
                                  AND fm.is_vice_leader = 1
                            )
                        )
                  )
              )
              OR (
                  action_kind = 'ceasefire_offer'
                  AND action_target_id IS NOT NULL
                  AND EXISTS (
                      SELECT 1
                      FROM ceasefire_proposals cp
                      JOIN factions f ON f.id = cp.to_faction_id
                      WHERE cp.season_id = user_notifications.season_id
                        AND cp.from_faction_id = user_notifications.action_target_id
                        AND f.season_id = user_notifications.season_id
                        AND (
                            f.leader_user_id = user_notifications.user_id
                            OR EXISTS (
                                SELECT 1 FROM faction_members fm
                                WHERE fm.faction_id = f.id
                                  AND fm.user_id = user_notifications.user_id
                                  AND fm.is_vice_leader = 1
                            )
                        )
                  )
              )
              OR (
                  action_kind = 'point_request'
                  AND action_target_id IS NOT NULL
                  AND EXISTS (
                      SELECT 1
                      FROM point_transfer_proposals ptp
                      JOIN factions f ON f.id = ptp.from_faction_id
                      WHERE ptp.season_id = user_notifications.season_id
                        AND ptp.to_faction_id = user_notifications.action_target_id
                        AND f.season_id = user_notifications.season_id
                        AND (
                            f.leader_user_id = user_notifications.user_id
                            OR EXISTS (
                                SELECT 1 FROM faction_members fm
                                WHERE fm.faction_id = f.id
                                  AND fm.user_id = user_notifications.user_id
                                  AND fm.is_vice_leader = 1
                            )
                        )
                  )
              )
              OR (
                  action_kind = 'cession_offer'
                  AND action_target_id IS NOT NULL
                  AND EXISTS (
                      SELECT 1
                      FROM cession_proposals ces
                      JOIN factions f ON f.id = CASE
                          WHEN ces.direction = 'request' THEN ces.from_faction_id
                          ELSE ces.to_faction_id
                      END
                      WHERE ces.season_id = user_notifications.season_id
                        AND ces.id = user_notifications.action_target_id
                        AND f.season_id = user_notifications.season_id
                        AND (
                            f.leader_user_id = user_notifications.user_id
                            OR EXISTS (
                                SELECT 1 FROM faction_members fm
                                WHERE fm.faction_id = f.id
                                  AND fm.user_id = user_notifications.user_id
                                  AND fm.is_vice_leader = 1
                            )
                        )
                  )
              )
              OR (
                  action_kind = 'point_request'
                  AND action_target_id IS NOT NULL
                  AND EXISTS (
                      SELECT 1
                      FROM point_transfer_proposals ptp
                      JOIN factions f ON f.id = ptp.from_faction_id
                      WHERE ptp.season_id = user_notifications.season_id
                        AND ptp.to_faction_id = user_notifications.action_target_id
                        AND f.season_id = user_notifications.season_id
                        AND (
                            f.leader_user_id = user_notifications.user_id
                            OR EXISTS (
                                SELECT 1 FROM faction_members fm
                                WHERE fm.faction_id = f.id
                                  AND fm.user_id = user_notifications.user_id
                                  AND fm.is_vice_leader = 1
                            )
                        )
                  )
              )
          )
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("起動時孤立要対応通知修復失敗: {}", e))?
    .rows_affected();
    if repaired_action_notifications > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 孤立・権限喪失した未読要対応通知 {} 件を既読化しました",
            repaired_action_notifications
        );
    }

    Ok(())
}

async fn scan_and_repair_board_cells(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    board: &Board,
    valid_factions: &ValidFactionMap,
) -> Result<BoardScanRepairResult, String> {
    let user_faction_rows = sqlx::query("SELECT id, faction_id FROM users")
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| format!("起動時ユーザー所属一覧取得失敗: {}", e))?;
    let mut user_factions: std::collections::HashMap<u32, u16> =
        std::collections::HashMap::with_capacity(user_faction_rows.len());
    for row in user_faction_rows {
        let uid_i64: i64 = row.get("id");
        let fid_i64: i64 = row.get("faction_id");
        if let (Ok(uid_u32), Ok(fid_u16)) = (u32::try_from(uid_i64), u16::try_from(fid_i64)) {
            if uid_u32 != 0 && fid_u16 != 0 && valid_factions.contains_key(&fid_u16) {
                user_factions.insert(uid_u32, fid_u16);
            }
        }
    }

    let w = board.width;
    let h = board.height;
    let mut ghost_diffs: Vec<(u16, u16, crate::board::Cell)> = Vec::new();
    let mut painter_repairs: Vec<(u16, u16, u32)> = Vec::new();
    let mut dev_repairs: Vec<(u16, u16, u8)> = Vec::new();
    let mut real_stats: std::collections::HashMap<u16, (i64, i64)> =
        std::collections::HashMap::with_capacity(valid_factions.len());
    let max_dev: u8 = match sqlx::query_scalar::<_, String>(
        "SELECT value FROM game_settings WHERE key = 'game_rules'",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| format!("起動時ゲームルール取得失敗: {}", e))?
    {
        Some(raw) => serde_json::from_str::<crate::board::GameRulesConfig>(&raw)
            .map(|r| r.max_development)
            .unwrap_or(crate::board::DEFAULT_MAX_DEVELOPMENT),
        None => crate::board::DEFAULT_MAX_DEVELOPMENT,
    }
    .max(crate::board::MIN_OWNED_DEVELOPMENT);
    for y in 0..h {
        let row_start = y * w;
        for x in 0..w {
            let idx = row_start + x;
            let cell = board.cells[idx];
            if !cell.is_land() {
                if cell.terrain != 0
                    || cell.faction_id != 0
                    || cell.color_id != 0
                    || cell.layers != 0
                    || cell.flags != 0
                    || cell.old_core_faction != 0
                {
                    ghost_diffs.push((x as u16, y as u16, crate::board::Cell::default()));
                }
                if board.cell_painters[idx] != 0 {
                    painter_repairs.push((x as u16, y as u16, 0));
                }
                if board.cell_development[idx] != 0 {
                    dev_repairs.push((x as u16, y as u16, 0));
                }
                continue;
            }
            let mut repaired = cell;
            let mut changed = false;
            if repaired.faction_id != 0 {
                if valid_factions.contains_key(&repaired.faction_id) {
                    let entry = real_stats.entry(repaired.faction_id).or_insert((0, 0));
                    entry.0 += 1;
                    if repaired.is_core() {
                        entry.1 += 1;
                        if repaired.assimilation_ticks() != 0
                            || repaired.old_core_faction != 0
                            || repaired.old_core_ttl() != 0
                        {
                            repaired.set_assimilation_ticks(0);
                            repaired.old_core_faction = 0;
                            repaired.set_old_core_ttl(0);
                            changed = true;
                        }
                    }
                } else {
                    repaired.faction_id = 0;
                    repaired.color_id = 0;
                    repaired.layers = 0;
                    repaired.set_core(false);
                    repaired.set_assimilation_ticks(0);
                    changed = true;
                }
            }
            if repaired.faction_id == 0
                && (repaired.color_id != 0
                    || repaired.layers != 0
                    || repaired.is_core()
                    || repaired.assimilation_ticks() != 0)
            {
                repaired.color_id = 0;
                repaired.layers = 0;
                repaired.set_core(false);
                repaired.set_assimilation_ticks(0);
                changed = true;
            }
            let cur_dev = board.cell_development[idx];
            if repaired.faction_id == 0 {
                if cur_dev != 0 {
                    dev_repairs.push((x as u16, y as u16, 0));
                }
            } else if cur_dev == 0 {
                dev_repairs.push((x as u16, y as u16, crate::board::MIN_OWNED_DEVELOPMENT));
            } else if cur_dev > max_dev {
                dev_repairs.push((x as u16, y as u16, max_dev));
            }
            let painter = board.cell_painters[idx];
            if painter != 0
                && (repaired.faction_id == 0
                    || user_factions.get(&painter).copied() != Some(repaired.faction_id))
            {
                painter_repairs.push((x as u16, y as u16, 0));
            }
            // 旧仕様では履歴の残存中にも同化が進んでいた。
            if !repaired.is_core()
                && repaired.has_old_core_history()
                && repaired.assimilation_ticks() != 0
            {
                repaired.set_assimilation_ticks(0);
                changed = true;
            }
            if repaired.old_core_faction != 0
                && (!valid_factions.contains_key(&repaired.old_core_faction)
                    || repaired.old_core_ttl() == 0)
            {
                repaired.old_core_faction = 0;
                repaired.set_old_core_ttl(0);
                changed = true;
            } else if repaired.old_core_faction == 0 && repaired.old_core_ttl() != 0 {
                repaired.set_old_core_ttl(0);
                changed = true;
            }
            if changed {
                ghost_diffs.push((x as u16, y as u16, repaired));
            }
        }
    }

    let saved_cids: Vec<usize> = if !ghost_diffs.is_empty() {
        let chunk_payloads = board.extract_chunks_bytes_with_diffs(&ghost_diffs);
        let cids: Vec<usize> = chunk_payloads.iter().map(|(cid, _)| *cid).collect();
        save_chunks_in_tx(&mut *tx, season_id, &chunk_payloads)
            .await
            .map_err(|e| format!("起動時幽霊領土修復チャンク保存失敗: {}", e))?;
        tracing::warn!(
            "起動時整合性リカバリ: 幽霊領土・旧中核履歴・同化進捗 {} マスを修復しました",
            ghost_diffs.len()
        );
        cids
    } else {
        Vec::new()
    };

    let saved_painter_cids: Vec<usize> = if !painter_repairs.is_empty() {
        let painter_payloads = board.extract_painter_chunks_bytes_with_diffs(&painter_repairs);
        let cids: Vec<usize> = painter_payloads.iter().map(|(cid, _)| *cid).collect();
        save_painter_chunks_in_tx(&mut *tx, season_id, &painter_payloads)
            .await
            .map_err(|e| format!("起動時塗りプレイヤー記録修復チャンク保存失敗: {}", e))?;
        tracing::warn!(
            "起動時整合性リカバリ: 空き地・海マス・非所属ユーザーの塗りプレイヤー記録 {} マスを修復しました",
            painter_repairs.len()
        );
        cids
    } else {
        Vec::new()
    };

    let saved_dev_cids: Vec<usize> = if !dev_repairs.is_empty() {
        let dev_payloads = board.extract_development_chunks_bytes_with_diffs(&dev_repairs);
        let cids: Vec<usize> = dev_payloads.iter().map(|(cid, _)| *cid).collect();
        save_development_chunks_in_tx(&mut *tx, season_id, &dev_payloads)
            .await
            .map_err(|e| format!("起動時開発度記録修復チャンク保存失敗: {}", e))?;
        tracing::warn!(
            "起動時整合性リカバリ: 開発度不整合 {} マスを修復しました",
            dev_repairs.len()
        );
        cids
    } else {
        Vec::new()
    };

    Ok(BoardScanRepairResult {
        real_stats,
        ghost_diffs,
        painter_repairs,
        dev_repairs,
        saved_cids,
        saved_painter_cids,
        saved_dev_cids,
    })
}

async fn repair_faction_board_stats(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    valid_factions: &ValidFactionMap,
    real_stats: &std::collections::HashMap<u16, (i64, i64)>,
) -> Result<(), String> {
    let mut repaired_factions = 0usize;
    for (&fid_u16, &(fid_i64, db_terr, db_core, db_extinct, db_ever_had)) in valid_factions {
        let (real_terr, real_core) = real_stats.get(&fid_u16).copied().unwrap_or((0, 0));
        let real_ever_had = if db_ever_had != 0 || real_terr > 0 || db_extinct != 0 {
            1i64
        } else {
            0i64
        };
        // 中核マス全喪失／領土全喪失の不整合勢力は再起動直後に次Tick滅亡待ちフラグ (1) を付与し、未入植や非中核領土維持中のみ 0 とする
        let real_extinct = if real_core > 0 || real_ever_had == 0 {
            0i64
        } else if db_core > 0 || db_extinct != 0 || real_terr == 0 {
            1i64
        } else {
            0i64
        };
        if db_terr != real_terr
            || db_core != real_core
            || db_ever_had != real_ever_had
            || db_extinct != real_extinct
        {
            sqlx::query(
                "UPDATE factions SET territory_count = ?, core_count = ?, is_extinct = ?, ever_had_territory = ? WHERE id = ?",
            )
            .bind(real_terr)
            .bind(real_core)
            .bind(real_extinct)
            .bind(real_ever_had)
            .bind(fid_i64)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("起動時勢力統計修復失敗 (faction_id={}): {}", fid_i64, e))?;
            repaired_factions += 1;
        }
    }
    if repaired_factions > 0 {
        tracing::warn!(
            "起動時整合性リカバリ: 盤面実集計との差異があった {} 勢力の統計を修復しました",
            repaired_factions
        );
    }

    Ok(())
}

async fn cleanup_stale_encirclement_db(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    board: &Board,
    valid_factions: &ValidFactionMap,
    ghost_diffs: &[(u16, u16, crate::board::Cell)],
) -> Result<(), String> {
    let ghost_map: std::collections::HashMap<usize, crate::board::Cell> = ghost_diffs
        .iter()
        .map(|&(x, y, cell)| (board.idx(x as usize, y as usize), cell))
        .collect();
    let stale_enc_count = board
        .cell_encirclement
        .iter()
        .filter(|&(&idx, &enc)| {
            let final_cell = ghost_map.get(&idx).copied().unwrap_or(board.cells[idx]);
            enc.owner_faction_id == 0
                || enc.ticks == 0
                || !final_cell.is_land()
                || final_cell.faction_id != enc.owner_faction_id
                || final_cell.is_core()
                || !valid_factions.contains_key(&enc.owner_faction_id)
        })
        .count();
    let db_enc_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cell_encirclement WHERE season_id = ?")
            .bind(season_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|e| format!("起動時包囲状態件数確認失敗: {}", e))?;
    let valid_enc_count = board.cell_encirclement.len().saturating_sub(stale_enc_count);
    if stale_enc_count > 0 || db_enc_count != valid_enc_count as i64 {
        let mut cleaned_enc = board.cell_encirclement.clone();
        cleaned_enc.retain(|&idx, &mut enc| {
            let final_cell = ghost_map.get(&idx).copied().unwrap_or(board.cells[idx]);
            enc.owner_faction_id != 0
                && enc.ticks > 0
                && final_cell.is_land()
                && final_cell.faction_id == enc.owner_faction_id
                && !final_cell.is_core()
                && valid_factions.contains_key(&enc.owner_faction_id)
        });
        replace_encirclement_in_tx(&mut *tx, season_id, &cleaned_enc)
            .await
            .map_err(|e| format!("起動時包囲状態整合修復失敗: {}", e))?;
        tracing::warn!(
            "起動時整合性リカバリ: 不整合な包囲経過状態を修復しました (stale_mem={}, db_before={}, valid={})",
            stale_enc_count,
            db_enc_count,
            cleaned_enc.len()
        );
    }

    Ok(())
}

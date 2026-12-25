use super::begin_immediate;
use super::logs::fetch_distinct_log_seasons;
use sqlx::SqlitePool;

/// 保持対象シーズンの行動ログ上限超過分と、一定世代より古い旧シーズンデータをクリーンアップする
#[cfg(test)]
pub async fn cleanup_old_data(pool: &SqlitePool, current_season_id: i64) {
    cleanup_old_data_with_shutdown(pool, current_season_id, None).await;
}

/// クリーンアップバッチ間の休止処理（他書き込みへのロック譲歩、シャットダウン時は即復帰）
async fn pause_between_cleanup_batches(
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
) {
    #[cfg(test)]
    {
        let _ = shutdown_rx;
        tokio::task::yield_now().await;
    }
    #[cfg(not(test))]
    {
        const CLEANUP_BATCH_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);
        if let Some(rx) = shutdown_rx {
            let mut rx_cloned = rx.clone();
            if *rx_cloned.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(CLEANUP_BATCH_PAUSE) => {}
                _ = rx_cloned.changed() => {}
            }
        } else {
            tokio::time::sleep(CLEANUP_BATCH_PAUSE).await;
        }
    }
}

/// 1シーズンあたりの塗り行動ログ保持上限（長期開催向け）
pub(crate) const MAX_TERRITORY_LOGS_PER_SEASON: i64 = 50_000;
/// 1シーズンあたりの通常行動ログ（外交・戦争・システム等）保持上限（長期開催向け）
pub(crate) const MAX_OTHER_LOGS_PER_SEASON: i64 = 30_000;

/// シャットダウン通知を監視しつつ、保持対象シーズンの行動ログ上限超過分・旧シーズンデータ削除・領域回収・WAL管理を実行する
pub async fn cleanup_old_data_with_shutdown(
    pool: &SqlitePool,
    current_season_id: i64,
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
) {
    const KEEP_RECENT_SEASONS: i64 = 4;
    const KEEP_RECENT_BLOB_SEASONS: i64 = 2;

    let is_shutting_down = || shutdown_rx.is_some_and(|rx| *rx.borrow());
    if is_shutting_down() {
        return;
    }

    // 保持境界は先に純粋計算し、EXISTS 確認の一時失敗で旧シーズンに無駄なトリムが走らないようにする
    let retention_cutoff: Option<i64> = if current_season_id > KEEP_RECENT_SEASONS {
        Some(current_season_id - KEEP_RECENT_SEASONS + 1)
    } else {
        None
    };
    let blob_retention_cutoff: Option<i64> = if current_season_id > KEEP_RECENT_BLOB_SEASONS {
        Some(current_season_id - KEEP_RECENT_BLOB_SEASONS + 1)
    } else {
        None
    };

    // 書き込みロックを取得する前に削除対象の有無を読み取りクエリで判定し、不要な BEGIN IMMEDIATE を避ける
    let old_season_cutoff: Option<i64> = if let Some(cutoff) = retention_cutoff {
        match sqlx::query_scalar::<_, i64>(
            r#"
            SELECT (
                EXISTS(SELECT 1 FROM player_logs WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cell_painter_chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cell_development_chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cell_encirclement WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM factions WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM alliances WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM alliance_members WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM alliance_requests WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM alliance_invites WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM alliance_cooldowns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM protectorates WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM protectorate_proposals WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM protectorate_cooldowns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM campaign_groups WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM campaign_history WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM campaigns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM diplomacy_wars WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM ceasefire_schedules WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM ceasefire_cooldowns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM ceasefire_proposals WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cession_proposals WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM point_transfer_proposals WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM point_mutation_ops WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM diplomacy_truces WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM season_map_meta WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM user_notifications WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM faction_create_cooldowns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM faction_join_request_cooldowns WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM faction_history WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
                OR EXISTS(SELECT 1 FROM timelapse_faction_names WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
                OR EXISTS(SELECT 1 FROM timelapse_faction_colors WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
                OR EXISTS(SELECT 1 FROM timelapse_alliances WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
                OR EXISTS(SELECT 1 FROM timelapse_diplomacy_snapshots WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
                OR EXISTS(SELECT 1 FROM timelapse_events WHERE season_id < ?1 AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1))
            )
            "#,
        )
        .bind(cutoff)
        .fetch_one(pool)
        .await
        {
            Ok(exists) if exists != 0 => Some(cutoff),
            Ok(_) => None,
            Err(e) => {
                tracing::error!("旧シーズンデータ有無の確認に失敗しました: {}", e);
                None
            }
        }
    } else {
        None
    };

    let mut blob_check_failed = false;
    let old_blob_cutoff: Option<i64> = if let Some(cutoff) = blob_retention_cutoff {
        match sqlx::query_scalar::<_, i64>(
            r#"
            SELECT (
                EXISTS(SELECT 1 FROM chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cell_painter_chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM cell_development_chunks WHERE season_id < ?1)
                OR EXISTS(SELECT 1 FROM season_map_meta WHERE season_id < ?1)
            )
            "#,
        )
        .bind(cutoff)
        .fetch_one(pool)
        .await
        {
            Ok(exists) if exists != 0 => Some(cutoff),
            Ok(_) => None,
            Err(e) => {
                tracing::error!("旧シーズンBLOB有無の確認に失敗しました: {}", e);
                blob_check_failed = true;
                None
            }
        }
    } else {
        None
    };

    if is_shutting_down() {
        return;
    }

    let mut target_seasons = match fetch_distinct_log_seasons(pool).await {
        Ok(seasons) => seasons,
        Err(e) => {
            tracing::error!("行動ログ保持シーズン一覧の取得に失敗しました: {}", e);
            vec![current_season_id]
        }
    };
    if !target_seasons.contains(&current_season_id) {
        target_seasons.push(current_season_id);
    }
    // 一括削除対象の旧シーズンは上限トリム対象から確実に除外する
    if let Some(cutoff_season) = retention_cutoff {
        target_seasons.retain(|&sid| sid >= cutoff_season);
    }

    let mut trim_targets: Vec<(i64, Option<i64>, Option<i64>)> = Vec::new();
    for sid in target_seasons {
        if is_shutting_down() {
            return;
        }
        let terr_cutoff_id: Option<i64> = match sqlx::query_scalar(
            "SELECT id FROM player_logs WHERE season_id = ? AND category = 'territory' ORDER BY id DESC LIMIT 1 OFFSET ?",
        )
        .bind(sid)
        .bind(MAX_TERRITORY_LOGS_PER_SEASON)
        .fetch_optional(pool)
        .await
        {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(
                    "塗り行動ログのクリーンアップ閾値取得に失敗しました (season_id={}): {}",
                    sid,
                    e
                );
                None
            }
        };

        let other_cutoff_id: Option<i64> = match sqlx::query_scalar(
            "SELECT id FROM player_logs WHERE season_id = ? AND category != 'territory' ORDER BY id DESC LIMIT 1 OFFSET ?",
        )
        .bind(sid)
        .bind(MAX_OTHER_LOGS_PER_SEASON)
        .fetch_optional(pool)
        .await
        {
            Ok(id) => id,
            Err(e) => {
                tracing::error!(
                    "通常行動ログのクリーンアップ閾値取得に失敗しました (season_id={}): {}",
                    sid,
                    e
                );
                None
            }
        };

        if terr_cutoff_id.is_some() || other_cutoff_id.is_some() {
            trim_targets.push((sid, terr_cutoff_id, other_cutoff_id));
        }
    }

    let mut deleted_any = false;

    // 実整理と同じ可視・非表示区分（旧所属宛ての非表示申請通知は 'hidden' 別枠）で集計し、
    // 可視通知30件＋非表示通知30件のようなユーザーを毎回誤抽出して空振り再集計するのを防ぐ
    // 塗りログは件数が多くなりやすいため別枠で上限管理し、短いバッチTXに分割してロック占有を抑える
    for (sid, terr_cutoff_id, other_cutoff_id) in trim_targets {
        if is_shutting_down() {
            return;
        }
        if let Some(cutoff_id) = terr_cutoff_id {
            if matches!(
                run_cleanup_delete_batches(
                    pool,
                    CleanupBatchQuery::SeasonLogsTerritory { sid, cutoff_id },
                    MAX_DELETE_BATCHES_PER_PASS,
                    shutdown_rx,
                    &mut deleted_any,
                )
                .await,
                BatchDeleteOutcome::Shutdown
            ) {
                return;
            }
        }

        if let Some(cutoff_id) = other_cutoff_id {
            if matches!(
                run_cleanup_delete_batches(
                    pool,
                    CleanupBatchQuery::SeasonLogsOther { sid, cutoff_id },
                    MAX_DELETE_BATCHES_PER_PASS,
                    shutdown_rx,
                    &mut deleted_any,
                )
                .await,
                BatchDeleteOutcome::Shutdown
            ) {
                return;
            }
        }
    }

    // 内部IDは単調増加し、保存対象外になるのは終了済みの古い側だけ。
    let expired = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT MAX(season_id) FROM timelapse_archives a WHERE retained = 0 AND season_id < ?
         AND (EXISTS(SELECT 1 FROM timelapse_frames WHERE season_id = a.season_id)
           OR EXISTS(SELECT 1 FROM timelapse_faction_names WHERE season_id = a.season_id)
           OR EXISTS(SELECT 1 FROM timelapse_faction_colors WHERE season_id = a.season_id)
           OR EXISTS(SELECT 1 FROM timelapse_alliances WHERE season_id = a.season_id)
           OR EXISTS(SELECT 1 FROM timelapse_diplomacy_snapshots WHERE season_id = a.season_id)
           OR EXISTS(SELECT 1 FROM timelapse_events WHERE season_id = a.season_id)
           OR NOT EXISTS(SELECT 1 FROM player_logs WHERE season_id = a.season_id))"
    ).bind(current_season_id).fetch_one(pool).await;
    match expired {
        Err(e) => tracing::error!("削除対象アーカイブの取得失敗: {}", e),
        Ok(Some(last)) => {
            match run_cleanup_delete_batches(
                pool, CleanupBatchQuery::OldTimelapse { cutoff: last + 1 },
                MAX_DELETE_BATCHES_PER_PASS, shutdown_rx, &mut deleted_any,
            ).await {
                BatchDeleteOutcome::Shutdown => return,
                BatchDeleteOutcome::IncompleteOrError => {}
                BatchDeleteOutcome::Completed => {
                    let cleanup = async {
                        let mut tx = begin_immediate(pool).await?;
                        let names = sqlx::query("DELETE FROM timelapse_faction_names WHERE season_id <= ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0)")
                            .bind(last).execute(&mut *tx).await?;
                        let colors = sqlx::query("DELETE FROM timelapse_faction_colors WHERE season_id <= ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0)")
                            .bind(last).execute(&mut *tx).await?;
                        let alliances = sqlx::query("DELETE FROM timelapse_alliances WHERE season_id <= ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0)")
                            .bind(last).execute(&mut *tx).await?;
                        let snaps = sqlx::query("DELETE FROM timelapse_diplomacy_snapshots WHERE season_id <= ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0)")
                            .bind(last).execute(&mut *tx).await?;
                        let events = sqlx::query("DELETE FROM timelapse_events WHERE season_id <= ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0)")
                            .bind(last).execute(&mut *tx).await?;
                        let archives = sqlx::query("DELETE FROM timelapse_archives WHERE retained = 0 AND season_id <= ?
                            AND NOT EXISTS(SELECT 1 FROM player_logs WHERE season_id = timelapse_archives.season_id)")
                            .bind(last).execute(&mut *tx).await?;
                        tx.commit().await?;
                        Ok::<_, sqlx::Error>(names.rows_affected() > 0 || colors.rows_affected() > 0 || alliances.rows_affected() > 0 || snaps.rows_affected() > 0 || events.rows_affected() > 0 || archives.rows_affected() > 0)
                    }.await;
                    match cleanup {
                        Ok(changed) => deleted_any |= changed,
                        Err(e) => tracing::error!("アーカイブ履歴の整理失敗: {}", e),
                    }
                }
            }
        }
        Ok(None) => {}
    }

    // 盤面チャンクは従来どおり2世代を保持する。
    let mut blobs_completed = !blob_check_failed;
    if let Some(blob_cutoff) = old_blob_cutoff {
        let chunks_completed = match run_cleanup_delete_batches(
            pool,
            CleanupBatchQuery::OldChunks { cutoff: blob_cutoff },
            MAX_DELETE_BATCHES_PER_PASS,
            shutdown_rx,
            &mut deleted_any,
        )
        .await
        {
            BatchDeleteOutcome::Shutdown => return,
            BatchDeleteOutcome::Completed => true,
            BatchDeleteOutcome::IncompleteOrError => false,
        };

        let painter_chunks_completed = match run_cleanup_delete_batches(
            pool,
            CleanupBatchQuery::OldPainterChunks { cutoff: blob_cutoff },
            MAX_DELETE_BATCHES_PER_PASS,
            shutdown_rx,
            &mut deleted_any,
        )
        .await
        {
            BatchDeleteOutcome::Shutdown => return,
            BatchDeleteOutcome::Completed => true,
            BatchDeleteOutcome::IncompleteOrError => false,
        };

        let dev_chunks_completed = match run_cleanup_delete_batches(
            pool,
            CleanupBatchQuery::OldDevChunks { cutoff: blob_cutoff },
            MAX_DELETE_BATCHES_PER_PASS,
            shutdown_rx,
            &mut deleted_any,
        )
        .await
        {
            BatchDeleteOutcome::Shutdown => return,
            BatchDeleteOutcome::Completed => true,
            BatchDeleteOutcome::IncompleteOrError => false,
        };

        blobs_completed = chunks_completed && painter_chunks_completed && dev_chunks_completed;
        if blobs_completed && !is_shutting_down() {
            if let Ok(mut tx) = begin_immediate(pool).await.map_err(|e| {
                tracing::error!("旧マップメタ削除TX開始に失敗しました: {}", e);
                e
            }) {
                match sqlx::query("DELETE FROM season_map_meta WHERE season_id < ?")
                    .bind(blob_cutoff)
                    .execute(&mut *tx)
                    .await
                {
                    Ok(res) => {
                        let affected = res.rows_affected();
                        if let Err(e) = tx.commit().await {
                            tracing::error!("旧マップメタ削除TXコミットに失敗しました: {}", e);
                        } else if affected > 0 {
                            deleted_any = true;
                        }
                    }
                    Err(e) => {
                        tracing::error!("旧マップメタ削除に失敗しました: {}", e);
                    }
                }
            }
        }
    }

    if let Some(cutoff_season) = old_season_cutoff {
        // 旧シーズンの行動ログもバッチTXで段階削除し、他操作の書き込み待機を最小化する
        let old_logs_completed = match run_cleanup_delete_batches(
            pool,
            CleanupBatchQuery::OldPlayerLogs { cutoff: cutoff_season },
            MAX_DELETE_BATCHES_PER_PASS,
            shutdown_rx,
            &mut deleted_any,
        )
        .await
        {
            BatchDeleteOutcome::Shutdown => return,
            BatchDeleteOutcome::Completed => true,
            BatchDeleteOutcome::IncompleteOrError => false,
        };

        if old_logs_completed && blobs_completed {
            if is_shutting_down() {
                return;
            }
            // ログとBLOBの削除完了後に、保持期間を過ぎた関連行を削除する
            if let Ok(mut tx) = begin_immediate(pool).await.map_err(|e| {
                tracing::error!("旧シーズンメタデータのクリーンアップTX開始に失敗しました: {}", e);
                e
            }) {
                let mut meta_deleted = false;
                let mut meta_ok = true;
                for sql in [
                    "DELETE FROM user_notifications WHERE season_id < ?",
                    "DELETE FROM cell_encirclement WHERE season_id < ?",
                    "DELETE FROM alliance_cooldowns WHERE season_id < ?",
                    "DELETE FROM protectorate_cooldowns WHERE season_id < ?",
                    "DELETE FROM protectorate_proposals WHERE season_id < ?",
                    "DELETE FROM protectorates WHERE season_id < ?",
                    "DELETE FROM alliance_requests WHERE season_id < ?",
                    "DELETE FROM alliance_invites WHERE season_id < ?",
                    "DELETE FROM alliance_members WHERE season_id < ?",
                    "DELETE FROM alliances WHERE season_id < ?",
                    "DELETE FROM diplomacy_wars WHERE season_id < ?",
                    "DELETE FROM campaign_groups WHERE season_id < ?",
                    "DELETE FROM campaign_history WHERE season_id < ?",
                    "DELETE FROM campaigns WHERE season_id < ?",
                    "DELETE FROM ceasefire_schedules WHERE season_id < ?",
                    "DELETE FROM ceasefire_cooldowns WHERE season_id < ?",
                    "DELETE FROM ceasefire_proposals WHERE season_id < ?",
                    "DELETE FROM cession_proposals WHERE season_id < ?",
                    "DELETE FROM point_transfer_proposals WHERE season_id < ?",
                    "DELETE FROM point_mutation_ops WHERE season_id < ?",
                    "DELETE FROM diplomacy_truces WHERE season_id < ?",
                    "DELETE FROM season_map_meta WHERE season_id < ?",
                    "DELETE FROM faction_members WHERE faction_id IN (SELECT id FROM factions WHERE season_id < ?)",
                    "DELETE FROM faction_join_requests WHERE faction_id IN (SELECT id FROM factions WHERE season_id < ?)",
                    "DELETE FROM faction_create_cooldowns WHERE season_id < ?",
                    "DELETE FROM faction_join_request_cooldowns WHERE season_id < ?",
                    "DELETE FROM faction_history WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM timelapse_faction_names WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM timelapse_faction_colors WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM timelapse_alliances WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM timelapse_diplomacy_snapshots WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM timelapse_events WHERE season_id < ? AND season_id NOT IN (SELECT season_id FROM timelapse_archives WHERE retained = 1)",
                    "DELETE FROM factions WHERE season_id < ?",
                ] {
                    match sqlx::query(sql).bind(cutoff_season).execute(&mut *tx).await {
                        Ok(res) => {
                            if res.rows_affected() > 0 {
                                meta_deleted = true;
                            }
                        }
                        Err(e) => {
                            tracing::error!("旧シーズンデータのクリーンアップに失敗しました ({}): {}", sql, e);
                            meta_ok = false;
                            break;
                        }
                    }
                }
                if meta_ok {
                    if let Err(e) = tx.commit().await {
                        tracing::error!("旧シーズンメタデータのクリーンアップTXコミットに失敗しました: {}", e);
                    } else if meta_deleted {
                        deleted_any = true;
                    }
                }
            }
        } else {
            tracing::warn!(
                "旧シーズンデータ（行動ログまたはBLOB）のクリーンアップが未完了のため、関連メタデータの削除を次回へ繰り越します (cutoff_season={})",
                cutoff_season
            );
        }
    }

    // 現シーズンのユーザー通知がカテゴリ別上限を超えた対象のみ、各カテゴリ最新30件を残して古い通知を整理する
    if !cleanup_excess_user_notifications(pool, current_season_id, shutdown_rx, &mut deleted_any).await {
        return;
    }

    // 削除対象がない回でも freelist_count を監視して空きページ回収を継続する
    let reclaimed_any = reclaim_freelist_pages(pool, shutdown_rx, deleted_any).await;

    if !is_shutting_down() {
        if deleted_any || reclaimed_any {
            if let Err(e) = sqlx::query("PRAGMA optimize").execute(pool).await {
                tracing::warn!("クリーンアップ後の PRAGMA optimize に失敗しました: {}", e);
            }
        }
    }
}


macro_rules! retention_category_sql {
    () => {
        concat!(
            "CASE WHEN ", super::notifications::visible_notification_sql!(),
            " THEN ", super::notifications::notif_category_case_sql!(),
            " ELSE 'hidden' END"
        )
    };
}
const HEAVY_NOTIF_USERS_PAGE_SIZE: usize = 500;
const LOG_DELETE_BATCH_SIZE: i64 = 500;
const TIMELAPSE_DELETE_BATCH_SIZE: i64 = 50;
const CHUNK_DELETE_BATCH_SIZE: i64 = 50;
const MAX_DELETE_BATCHES_PER_PASS: usize = 512;

const HEAVY_NOTIF_USERS_SQL: &str = concat!(
    "SELECT user_id FROM (",
    "SELECT user_id, ",
    retention_category_sql!(),
    " AS category FROM user_notifications WHERE season_id = ? AND user_id > ?",
    ") GROUP BY user_id HAVING ",
    "SUM(CASE WHEN category = 'war' THEN 1 ELSE 0 END) > ? ",
    "OR SUM(CASE WHEN category = 'diplomacy' THEN 1 ELSE 0 END) > ? ",
    "OR SUM(CASE WHEN category = 'faction' THEN 1 ELSE 0 END) > ? ",
    "OR SUM(CASE WHEN category = 'system' THEN 1 ELSE 0 END) > ? ",
    "OR SUM(CASE WHEN category = 'hidden' THEN 1 ELSE 0 END) > ? ",
    "ORDER BY user_id ASC LIMIT 500",
);
const HEAVY_NOTIF_CATEGORIES_FOR_USER_SQL: &str = concat!(
    "SELECT ",
    retention_category_sql!(),
    " AS category FROM user_notifications WHERE season_id = ? AND user_id = ? GROUP BY category HAVING COUNT(*) > ?",
);
const NOTIF_CUTOFF_SQL: &str = concat!(
    "SELECT id FROM user_notifications WHERE season_id = ? AND user_id = ? AND (",
    retention_category_sql!(),
    ") = ? ORDER BY id DESC LIMIT 1 OFFSET ?",
);
const NOTIF_DELETE_SQL: &str = concat!(
    "DELETE FROM user_notifications WHERE id IN (SELECT id FROM user_notifications WHERE season_id = ? AND user_id = ? AND (",
    retention_category_sql!(),
    ") = ? AND id <= ? ORDER BY id ASC LIMIT ?)",
);


enum CleanupBatchQuery {
    SeasonLogsTerritory { sid: i64, cutoff_id: i64 },
    SeasonLogsOther { sid: i64, cutoff_id: i64 },
    OldTimelapse { cutoff: i64 },
    OldChunks { cutoff: i64 },
    OldPainterChunks { cutoff: i64 },
    OldDevChunks { cutoff: i64 },
    OldPlayerLogs { cutoff: i64 },
    UserNotifications {
        season_id: i64,
        user_id: i64,
        category: String,
        keep_per_category: i64,
    },
}

enum BatchDeleteOutcome {
    Shutdown,
    Completed,
    IncompleteOrError,
}

async fn run_cleanup_delete_batches(
    pool: &SqlitePool,
    query: CleanupBatchQuery,
    max_batches: usize,
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
    deleted_any: &mut bool,
) -> BatchDeleteOutcome {
    let is_shutting_down = || shutdown_rx.is_some_and(|rx| *rx.borrow());
    let (sql, batch_size, label) = match query {
        CleanupBatchQuery::SeasonLogsTerritory { sid, .. } => (
            "DELETE FROM player_logs WHERE id IN (SELECT id FROM player_logs WHERE season_id = ? AND category = 'territory' AND id <= ? ORDER BY id ASC LIMIT ?)",
            LOG_DELETE_BATCH_SIZE,
            format!("塗り行動ログのクリーンアップ (season_id={})", sid),
        ),
        CleanupBatchQuery::SeasonLogsOther { sid, .. } => (
            "DELETE FROM player_logs WHERE id IN (SELECT id FROM player_logs WHERE season_id = ? AND category != 'territory' AND id <= ? ORDER BY id ASC LIMIT ?)",
            LOG_DELETE_BATCH_SIZE,
            format!("通常行動ログのクリーンアップ (season_id={})", sid),
        ),
        CleanupBatchQuery::OldTimelapse { .. } => (
            "DELETE FROM timelapse_frames WHERE id IN (SELECT id FROM timelapse_frames WHERE season_id < ? AND season_id IN (SELECT season_id FROM timelapse_archives WHERE retained = 0) LIMIT ?)",
            TIMELAPSE_DELETE_BATCH_SIZE,
            "旧タイムラプス削除".to_string(),
        ),
        CleanupBatchQuery::OldChunks { .. } => (
            "DELETE FROM chunks WHERE rowid IN (SELECT rowid FROM chunks WHERE season_id < ? LIMIT ?)",
            CHUNK_DELETE_BATCH_SIZE,
            "旧チャンク削除".to_string(),
        ),
        CleanupBatchQuery::OldPainterChunks { .. } => (
            "DELETE FROM cell_painter_chunks WHERE rowid IN (SELECT rowid FROM cell_painter_chunks WHERE season_id < ? LIMIT ?)",
            CHUNK_DELETE_BATCH_SIZE,
            "旧塗りプレイヤーチャンク削除".to_string(),
        ),
        CleanupBatchQuery::OldDevChunks { .. } => (
            "DELETE FROM cell_development_chunks WHERE rowid IN (SELECT rowid FROM cell_development_chunks WHERE season_id < ? LIMIT ?)",
            CHUNK_DELETE_BATCH_SIZE,
            "旧開発度チャンク削除".to_string(),
        ),
        CleanupBatchQuery::OldPlayerLogs { .. } => (
            "DELETE FROM player_logs WHERE id IN (SELECT id FROM player_logs WHERE season_id < ? LIMIT ?)",
            LOG_DELETE_BATCH_SIZE,
            "旧シーズン行動ログのクリーンアップ".to_string(),
        ),
        CleanupBatchQuery::UserNotifications { user_id, ref category, .. } => (
            NOTIF_DELETE_SQL,
            LOG_DELETE_BATCH_SIZE,
            format!("ユーザー通知整理 (user_id={}, category={})", user_id, category),
        ),
    };

    for batch_idx in 0..max_batches {
        if is_shutting_down() {
            return BatchDeleteOutcome::Shutdown;
        }
        let mut tx = match begin_immediate(pool).await {
            Ok(tx) => tx,
            Err(e) => {
                tracing::error!("{}TX開始に失敗しました: {}", label, e);
                return BatchDeleteOutcome::IncompleteOrError;
            }
        };
        let exec_res = match &query {
            CleanupBatchQuery::SeasonLogsTerritory { sid, cutoff_id }
            | CleanupBatchQuery::SeasonLogsOther { sid, cutoff_id } => {
                sqlx::query(sql).bind(sid).bind(cutoff_id).bind(batch_size).execute(&mut *tx).await
            }
            CleanupBatchQuery::OldTimelapse { cutoff }
            | CleanupBatchQuery::OldChunks { cutoff }
            | CleanupBatchQuery::OldPainterChunks { cutoff }
            | CleanupBatchQuery::OldDevChunks { cutoff }
            | CleanupBatchQuery::OldPlayerLogs { cutoff } => {
                sqlx::query(sql).bind(cutoff).bind(batch_size).execute(&mut *tx).await
            }
            CleanupBatchQuery::UserNotifications { season_id, user_id, category, keep_per_category } => {
                // 各削除トランザクション内で対象と境界を再判定し、マップ再生成後の保持対象通知を誤削除しない
                let cutoff_id: Option<i64> = match sqlx::query_scalar(NOTIF_CUTOFF_SQL)
                    .bind(season_id)
                    .bind(user_id)
                    .bind(category)
                    .bind(keep_per_category)
                    .fetch_optional(&mut *tx)
                    .await
                {
                    Ok(id) => id,
                    Err(e) => {
                        tracing::error!("{}の境界再判定に失敗しました: {}", label, e);
                        return BatchDeleteOutcome::IncompleteOrError;
                    }
                };
                let Some(cid) = cutoff_id else {
                    return BatchDeleteOutcome::Completed;
                };
                sqlx::query(sql)
                    .bind(season_id)
                    .bind(user_id)
                    .bind(category)
                    .bind(cid)
                    .bind(batch_size)
                    .execute(&mut *tx)
                    .await
            }
        };
        let affected = match exec_res {
            Ok(res) => res.rows_affected(),
            Err(e) => {
                tracing::error!("{}に失敗しました: {}", label, e);
                return BatchDeleteOutcome::IncompleteOrError;
            }
        };
        if let Err(e) = tx.commit().await {
            tracing::error!("{}TXコミットに失敗しました: {}", label, e);
            return BatchDeleteOutcome::IncompleteOrError;
        }
        if affected > 0 {
            *deleted_any = true;
        }
        if affected < batch_size as u64 {
            return BatchDeleteOutcome::Completed;
        }
        // wal_autocheckpoint=0 運用のため、長い削除ループ中も定期的に PASSIVE チェックポイントで WAL 肥大を抑える
        if (batch_idx + 1) % 8 == 0 {
            let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
                .execute(pool)
                .await;
        }
        pause_between_cleanup_batches(shutdown_rx).await;
    }
    BatchDeleteOutcome::IncompleteOrError
}


/// 現シーズンのユーザー通知がカテゴリ別上限を超えた対象のみ、各カテゴリ最新 30 件を残して古い通知を整理する。
/// シャットダウンシグナルで中断した場合は `false` を返す。
async fn cleanup_excess_user_notifications(
    pool: &SqlitePool,
    current_season_id: i64,
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
    deleted_any: &mut bool,
) -> bool {
    let is_shutting_down = || shutdown_rx.is_some_and(|rx| *rx.borrow());
    if !is_shutting_down() {
        const MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY: i64 = 50;
        const KEEP_NOTIF_PER_CATEGORY: i64 = super::MAX_NOTIF_PER_CATEGORY;
        let mut last_user_id: i64 = 0;
        let mut notification_batches = 0usize;
        loop {
            if is_shutting_down() {
                return false;
            }
            let heavy_users: Vec<i64> = match sqlx::query_scalar(HEAVY_NOTIF_USERS_SQL)
                .bind(current_season_id)
                .bind(last_user_id)
                .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                .fetch_all(pool)
                .await
            {
                Ok(users) => users,
                Err(e) => {
                    tracing::error!("ユーザー通知超過対象の確認に失敗しました: {}", e);
                    break;
                }
            };
            if heavy_users.is_empty() {
                break;
            }
            let page_len = heavy_users.len();
            if let Some(&tail_uid) = heavy_users.last() {
                last_user_id = tail_uid;
            }
            for target_uid in heavy_users {
                if is_shutting_down() {
                    return false;
                }
                let categories: Vec<String> = match sqlx::query_scalar(HEAVY_NOTIF_CATEGORIES_FOR_USER_SQL)
                    .bind(current_season_id)
                    .bind(target_uid)
                    .bind(MAX_NOTIF_TRIM_THRESHOLD_PER_CATEGORY)
                    .fetch_all(pool)
                    .await
                {
                    Ok(cats) => cats,
                    Err(e) => {
                        tracing::error!(
                            "ユーザー通知の超過カテゴリ確認に失敗しました (user_id={}): {}",
                            target_uid,
                            e
                        );
                        continue;
                    }
                };
                for category in categories {
                    if is_shutting_down() {
                        return false;
                    }
                    if matches!(
                        run_cleanup_delete_batches(
                            pool,
                            CleanupBatchQuery::UserNotifications {
                                season_id: current_season_id,
                                user_id: target_uid,
                                category,
                                keep_per_category: KEEP_NOTIF_PER_CATEGORY,
                            },
                            MAX_DELETE_BATCHES_PER_PASS,
                            shutdown_rx,
                            &mut *deleted_any,
                        )
                        .await,
                        BatchDeleteOutcome::Shutdown
                    ) {
                        return false;
                    }
                    // 端数だけの削除もユーザー・カテゴリをまたいで数える。
                    notification_batches += 1;
                    if notification_batches % 8 == 0 {
                        let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
                            .execute(pool)
                            .await;
                        pause_between_cleanup_batches(shutdown_rx).await;
                    }
                }
            }
            if page_len < HEAVY_NOTIF_USERS_PAGE_SIZE {
                break;
            }
        }
    }

    true
}

/// `freelist_count` を監視し、incremental vacuum が有効な場合に空きページ回収を継続する。
async fn reclaim_freelist_pages(
    pool: &SqlitePool,
    shutdown_rx: Option<&tokio::sync::watch::Receiver<bool>>,
    deleted_any: bool,
) -> bool {
    let is_shutting_down = || shutdown_rx.is_some_and(|rx| *rx.borrow());
    let mut reclaimed_any = false;
    if !is_shutting_down() {
        if deleted_any {
            let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
                .execute(pool)
                .await;
        }
        let auto_vacuum_mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        if auto_vacuum_mode == 2 {
            const MAX_VACUUM_ROUNDS: usize = 10;
            for round_idx in 0..MAX_VACUUM_ROUNDS {
                if is_shutting_down() {
                    return reclaimed_any;
                }
                let before_free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0);
                if before_free <= 0 {
                    break;
                }
                if let Err(e) = sqlx::query("PRAGMA incremental_vacuum(500)")
                    .execute(pool)
                    .await
                {
                    tracing::warn!("クリーンアップ後のインクリメンタルバキュームに失敗しました: {}", e);
                    break;
                }
                let after_free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
                    .fetch_one(pool)
                    .await
                    .unwrap_or(0);
                if after_free < before_free {
                    reclaimed_any = true;
                }
                if after_free <= 0 || after_free >= before_free {
                    break;
                }
                if (round_idx + 1) % 3 == 0 {
                    let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
                        .execute(pool)
                        .await;
                }
                pause_between_cleanup_batches(shutdown_rx).await;
            }
        }
    }

    reclaimed_any
}

/// 肥大化 WAL の RESTART / TRUNCATE を短い busy_timeout (250ms) で試行し、完了後に元の設定へ戻す
async fn checkpoint_wal_escalated_short_timeout(pool: &SqlitePool) {
    let mut conn = match pool.acquire().await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("WAL チェックポイント用DB接続取得に失敗しました: {}", e);
            return;
        }
    };
    let Ok(timeout) = sqlx::query_scalar::<_, i64>("PRAGMA busy_timeout").fetch_one(&mut *conn).await else {
        tracing::warn!("WAL チェックポイント前の busy_timeout 取得に失敗しました");
        return;
    };
    // await 中のキャンセルでも短いタイムアウトの接続をプールへ返さない。
    struct RestoreGuard<'a>(&'a mut sqlx::pool::PoolConnection<sqlx::Sqlite>, bool);
    impl Drop for RestoreGuard<'_> {
        fn drop(&mut self) {
            if !self.1 { self.0.close_on_drop(); }
        }
    }
    let mut guard = RestoreGuard(&mut conn, false);
    let conn = &mut **guard.0;
    if let Err(e) = sqlx::query("PRAGMA busy_timeout = 250")
        .execute(&mut *conn)
        .await
    {
        tracing::warn!("WAL チェックポイント用 busy_timeout 短縮に失敗しました: {}", e);
        return;
    }

    match sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(RESTART)")
        .fetch_one(&mut *conn)
        .await
    {
        Ok((r_busy, r_log, r_ckpt)) => {
            if r_busy == 0 && r_log > 16_384 {
                if let Err(e) =
                    sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(TRUNCATE)")
                        .fetch_one(&mut *conn)
                        .await
                {
                    tracing::warn!("肥大化 WAL の TRUNCATE チェックポイントに失敗しました: {}", e);
                }
            } else if r_busy != 0 && r_log > r_ckpt {
                tracing::warn!(
                    "RESTART WAL チェックポイント後も未反映フレームが残っています (busy={}, log={}, checkpointed={})",
                    r_busy,
                    r_log,
                    r_ckpt
                );
            }
        }
        Err(e) => {
            tracing::warn!("肥大化 WAL の RESTART チェックポイントに失敗しました: {}", e);
        }
    }

    if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA busy_timeout = {timeout}")))
        .execute(&mut *conn)
        .await
    {
        tracing::warn!("WAL チェックポイント後の busy_timeout 復元に失敗しました: {}", e);
    } else {
        guard.1 = true;
    }
}

/// 定期 WAL チェックポイントを実行し、許可時のみ肥大化に対して RESTART / TRUNCATE へエスカレーションする
pub async fn checkpoint_wal_periodic_ex(pool: &SqlitePool, allow_escalate: bool) {
    match sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(PASSIVE)")
        .fetch_one(pool)
        .await
    {
        Ok((busy, log, checkpointed)) => {
            if !allow_escalate {
                if log > 2000 || (busy != 0 && log > checkpointed) {
                    tracing::debug!(
                        "バックアップ実行中のため WAL チェックポイントを PASSIVE に留めました (busy={}, log={}, checkpointed={})",
                        busy,
                        log,
                        checkpointed
                    );
                }
                return;
            }
            if log > 16_384 || (busy != 0 && log > 4096) {
                checkpoint_wal_escalated_short_timeout(pool).await;
            } else if log > 2000 || (busy != 0 && log > checkpointed) {
                tracing::warn!(
                    "WAL チェックポイントに未反映フレームが残っています (busy={}, log={}, checkpointed={})",
                    busy,
                    log,
                    checkpointed
                );
            }
        }
        Err(e) => {
            tracing::warn!("定期 WAL チェックポイントに失敗しました: {}", e);
        }
    }
}

/// 定期 WAL チェックポイントを実行する（エスカレーション許可）
#[cfg(test)]
pub async fn checkpoint_wal_periodic(pool: &SqlitePool) {
    checkpoint_wal_periodic_ex(pool, true).await;
}

/// シャットダウン時等に WAL を TRUNCATE チェックポイントし、(busy, log, checkpointed) を返す
pub async fn checkpoint_wal_truncate(pool: &SqlitePool) -> Result<(i64, i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64, i64)>("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn checkpoint_restores_connection_specific_timeout() {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1).connect("sqlite::memory:").await.unwrap();
    sqlx::query("PRAGMA busy_timeout = 4321").execute(&pool).await.unwrap();
    checkpoint_wal_escalated_short_timeout(&pool).await;
    let timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout").fetch_one(&pool).await.unwrap();
    assert_eq!(timeout, 4321);
}

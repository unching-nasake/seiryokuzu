use super::super::*;

async fn reconcile_timelapse_diplomacy_after_prune_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    deleted_non_zero_max_event_id: Option<i64>,
) -> Result<(), String> {
    // ギャップ直後の残存最古（tick_number != 0）フレームへ、削除区間の最新スナップショットを引き継ぐ
    let earliest_non_zero: Option<i64> = sqlx::query_scalar(
        "SELECT MIN(id) FROM timelapse_frames WHERE season_id = ? AND tick_number != 0",
    )
    .bind(season_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| format!("残存最古フレーム確認失敗: {e}"))?
    .flatten();

    if let Some(target_frame_id) = earliest_non_zero {
        let already_has_snap: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM timelapse_diplomacy_snapshots WHERE season_id = ? AND frame_id = ?)",
        )
        .bind(season_id)
        .bind(target_frame_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| format!("残存最古フレーム外交スナップショット確認失敗: {e}"))?;

        if !already_has_snap {
            let carried: Option<String> = sqlx::query_scalar(
                r#"
                SELECT state_json
                FROM timelapse_diplomacy_snapshots
                WHERE season_id = ?1
                  AND frame_id < ?2
                  AND frame_id NOT IN (SELECT id FROM timelapse_frames WHERE season_id = ?1)
                ORDER BY frame_id DESC
                LIMIT 1
                "#,
            )
            .bind(season_id)
            .bind(target_frame_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|e| format!("引き継ぎ外交スナップショット取得失敗: {e}"))?;

            if let Some(state_json) = carried {
                sqlx::query(
                    "INSERT OR IGNORE INTO timelapse_diplomacy_snapshots (season_id, frame_id, state_json) VALUES (?, ?, ?)",
                )
                .bind(season_id)
                .bind(target_frame_id)
                .bind(state_json)
                .execute(&mut **tx)
                .await
                .map_err(|e| format!("外交スナップショット引き継ぎ保存失敗: {e}"))?;
            }
        }
    }

    // 削除されたフレームに属する不要スナップショットを整理する
    sqlx::query(
        r#"
        DELETE FROM timelapse_diplomacy_snapshots
        WHERE season_id = ?1
          AND frame_id NOT IN (SELECT id FROM timelapse_frames WHERE season_id = ?1)
        "#,
    )
    .bind(season_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("孤立外交スナップショット削除失敗: {e}"))?;

    // 削除された中間フレーム区間のみの出来事ログを整理し、次フレームへの大量集約を防ぐ
    if let Some(max_del_ev) = deleted_non_zero_max_event_id {
        let max_zero_ev: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(last_event_id), 0) FROM timelapse_frames WHERE season_id = ? AND tick_number = 0",
        )
        .bind(season_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| format!("初期フレーム出来事境界確認失敗: {e}"))?;

        if max_del_ev > max_zero_ev {
            sqlx::query(
                "DELETE FROM timelapse_events WHERE season_id = ? AND id > ? AND id <= ?",
            )
            .bind(season_id)
            .bind(max_zero_ev)
            .bind(max_del_ev)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("削除区間タイムラプス出来事整理失敗: {e}"))?;
        }
    }

    Ok(())
}

/// シーズンあたりのタイムラプス上限超過時、初期フレーム (`tick_number = 0`) と最新キーフレーム群を保護しつつ
/// 古いフレームをキーフレーム依存チェイン (GOP) 単位で安全削除し、孤立デルタの発生を防ぐ
pub(in crate::state) async fn prune_excess_timelapse_frames_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    max_frames: i64,
    protected_keyframe_id: Option<i64>,
) -> Result<u64, String> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timelapse_frames WHERE season_id = ?")
        .bind(season_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| format!("タイムラプス件数確認失敗: {}", e))?;
    if count <= max_frames {
        return Ok(0);
    }
    let excess = count - max_frames;

    // 最新の区間を除いた削除候補から境界を求める。保護中の差分を件数に含めると、
    // Tick 0 の手動撮影が多い場合に超過しても削除できない。
    let cutoff_opt: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT id FROM timelapse_frames
        WHERE season_id = ? AND tick_number != 0
          AND (? IS NULL OR id < ?)
        ORDER BY id ASC
        LIMIT 1 OFFSET ?
        "#,
    )
    .bind(season_id)
    .bind(protected_keyframe_id)
    .bind(protected_keyframe_id)
    .bind(excess - 1)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| format!("タイムラプス削除境界取得失敗: {}", e))?;

    let Some(cutoff_id) = cutoff_opt else {
        // tick_number != 0 の件数が excess 未満の場合は、保護対象 GOP 外の tick_number != 0 を先に削除し、
        // それでも超過する分のみ「残存デルタから参照されていない tick_number = 0 フレーム」を古い順に削除する
        let mut total_deleted: u64 = 0;
        let non_zero_deleted: Vec<Option<i64>> = if let Some(pkf) = protected_keyframe_id {
            sqlx::query_scalar(
                r#"
                DELETE FROM timelapse_frames
                WHERE season_id = ? AND tick_number != 0
                  AND id < ? AND (keyframe_id IS NULL OR keyframe_id != ?)
                RETURNING last_event_id
                "#,
            )
            .bind(season_id)
            .bind(pkf)
            .bind(pkf)
            .fetch_all(&mut **tx)
            .await
        } else {
            sqlx::query_scalar(
                "DELETE FROM timelapse_frames WHERE season_id = ? AND tick_number != 0 RETURNING last_event_id",
            )
            .bind(season_id)
            .fetch_all(&mut **tx)
            .await
        }
        .map_err(|e| format!("タイムラプス超過フレーム削除失敗: {}", e))?;
        total_deleted += non_zero_deleted.len() as u64;
        let mut max_del_ev = non_zero_deleted.into_iter().flatten().max();

        let remaining_excess = excess.saturating_sub(total_deleted as i64);
        if remaining_excess > 0 {
            // 初回の盤面は削除候補の最後に回す。参照中の全量フレームは常に保護する。
            let zero_deleted: Vec<Option<i64>> = sqlx::query_scalar(
                r#"
                DELETE FROM timelapse_frames
                WHERE id IN (
                    SELECT id FROM timelapse_frames
                    WHERE season_id = ?1 AND tick_number = 0
                      AND (?2 IS NULL OR id != ?2)
                      AND id NOT IN (
                          SELECT keyframe_id FROM timelapse_frames
                          WHERE season_id = ?1 AND keyframe_id IS NOT NULL
                      )
                    ORDER BY id = (SELECT MIN(id) FROM timelapse_frames WHERE season_id = ?1), id
                    LIMIT ?3
                )
                RETURNING last_event_id
                "#,
            )
            .bind(season_id)
            .bind(protected_keyframe_id)
            .bind(remaining_excess)
            .fetch_all(&mut **tx)
            .await
            .map_err(|e| format!("タイムラプス初期超過フレーム削除失敗: {}", e))?;
            total_deleted += zero_deleted.len() as u64;
            if let Some(zero_max) = zero_deleted.into_iter().flatten().max() {
                max_del_ev = Some(max_del_ev.map_or(zero_max, |cur| cur.max(zero_max)));
            }
        }
        if total_deleted > 0 {
            reconcile_timelapse_diplomacy_after_prune_in_tx(tx, season_id, max_del_ev).await?;
        }
        return Ok(total_deleted);
    };

    // cutoff_id まで削除すると直後の残存フレームが差分チェイン切断（孤立デルタ）になる場合、
    // その差分が依存するキーフレーム配下の後続差分もまとめて GOP 単位で削除する
    let next_row = sqlx::query(
        r#"
        SELECT id, encoding, keyframe_id FROM timelapse_frames
        WHERE season_id = ? AND tick_number != 0 AND id > ?
        ORDER BY id ASC
        LIMIT 1
        "#,
    )
    .bind(season_id)
    .bind(cutoff_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| format!("タイムラプス後続フレーム確認失敗: {}", e))?;

    let mut effective_cutoff_id = cutoff_id;
    if let Some(row) = next_row {
        let next_enc: i64 = row.get("encoding");
        let next_kf_id: Option<i64> = row.get("keyframe_id");
        if next_enc == crate::timelapse::TIMELAPSE_ENCODING_DELTA {
            if let Some(kf_id) = next_kf_id {
                if protected_keyframe_id != Some(kf_id) {
                    // 同一シーズンの差分は連続する。次の区間の先頭で探索を止める。
                    let next: Option<i64> = sqlx::query_scalar(
                        "SELECT id FROM timelapse_frames WHERE season_id = ? AND id > ?
                         AND (keyframe_id IS NULL OR keyframe_id != ?) ORDER BY id LIMIT 1",
                    )
                    .bind(season_id)
                    .bind(cutoff_id)
                    .bind(kf_id)
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(|e| format!("タイムラプスGOP末尾取得失敗: {}", e))?;
                    effective_cutoff_id = next.map_or(i64::MAX, |id| id - 1);
                }
            }
        }
    }

    let deleted_events: Vec<Option<i64>> = sqlx::query_scalar(
        "DELETE FROM timelapse_frames WHERE season_id = ? AND tick_number != 0 AND id <= ? RETURNING last_event_id",
    )
    .bind(season_id)
    .bind(effective_cutoff_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("タイムラプス超過フレーム削除失敗: {}", e))?;

    let deleted_count = deleted_events.len() as u64;
    if deleted_count > 0 {
        let max_del_ev = deleted_events.into_iter().flatten().max();
        reconcile_timelapse_diplomacy_after_prune_in_tx(tx, season_id, max_del_ev).await?;
    }

    Ok(deleted_count)
}

/// 初期フルフレーム用の生盤面を gzip 圧縮する（ロック取得前・TX 開始前に実行する）
pub(crate) async fn compress_initial_timelapse_frame(
    raw_bytes: Vec<u8>,
) -> Result<(Arc<Vec<u8>>, Vec<u8>), String> {
    let raw_arc = Arc::new(raw_bytes);
    let raw_for_enc = Arc::clone(&raw_arc);
    let gz = tokio::task::spawn_blocking(move || crate::timelapse::compress_gzip_fast(&raw_for_enc))
        .await
        .map_err(|e| format!("初期タイムラプス圧縮タスク失敗: {}", e))??;
    Ok((raw_arc, gz))
}

pub(crate) use crate::timelapse::{compute_timelapse_content_hash, is_strong_timelapse_content_hash};

/// 盤面初期化と同一トランザクション内で初期フルフレーム (tick_number = 0) を記録する
#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_initial_timelapse_frame_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    board_width: usize,
    board_height: usize,
    raw_bytes: &[u8],
    snapshot_gz: &[u8],
    max_layers: u8,
    assimilation_required_ticks: u8,
) -> Result<i64, String> {
    let now = now_rfc3339();
    let content_hash = compute_timelapse_content_hash(board_width, board_height, raw_bytes);
    let last_event_id =
        crate::db::timelapse_diplomacy::latest_timelapse_event_id_in_tx(&mut *tx, season_id).await?;
    let diplomacy_json = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(
        &mut *tx,
        season_id,
        0,
    )
    .await?;
    let res = sqlx::query(
        r#"
        INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, max_layers, assimilation_required_ticks, content_hash, last_event_id, created_at)
        VALUES (?, 0, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(season_id)
    .bind(board_width as i64)
    .bind(board_height as i64)
    .bind(snapshot_gz)
    .bind(crate::timelapse::TIMELAPSE_ENCODING_FULL)
    .bind(max_layers as i64)
    .bind(assimilation_required_ticks as i64)
    .bind(&content_hash)
    .bind(last_event_id)
    .bind(&now)
    .execute(&mut **tx)
    .await
    .map_err(|e| format!("初期タイムラプス保存失敗: {}", e))?;
    let frame_id = res.last_insert_rowid();
    crate::db::timelapse_diplomacy::record_diplomacy_snapshot_if_changed_in_tx(
        &mut *tx,
        season_id,
        frame_id,
        None,
        &diplomacy_json,
    )
    .await?;
    Ok(frame_id)
}

/// タイムラプス記録用の同盟スナップショット 1 件
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimelapseAllianceSnapshot {
    pub id: i64,
    pub name: String,
    pub color_id: i64,
    pub members: Vec<i64>,
}

/// 指定シーズンの現在の同盟一覧を正規化 JSON 文字列として取得する
pub(in crate::state) async fn fetch_alliances_snapshot_json<'e>(
    exec: impl sqlx::Executor<'e, Database = sqlx::Sqlite>,
    season_id: i64,
) -> Result<String, String> {
    let rows = sqlx::query_as::<_, (i64, String, i64, i64)>(
        "SELECT a.id, a.name, a.color_id, m.faction_id
         FROM alliances a
         JOIN live_alliance_members m ON a.id = m.alliance_id AND a.season_id=m.season_id
         WHERE a.season_id = ?
         ORDER BY a.id ASC, m.designated DESC, m.id ASC",
    )
    .bind(season_id)
    .fetch_all(exec)
    .await
    .map_err(|e| format!("タイムラプス同盟情報取得失敗: {}", e))?;

    let mut alliances: Vec<TimelapseAllianceSnapshot> = Vec::new();
    for (id, name, color_id, fid) in rows {
        if alliances.last().is_none_or(|a| a.id != id) {
            alliances.push(TimelapseAllianceSnapshot {
                id,
                name,
                color_id,
                members: Vec::new(),
            });
        }
        alliances.last_mut().unwrap().members.push(fid);
    }
    serde_json::to_string(&alliances)
        .map_err(|e| format!("タイムラプス同盟情報シリアライズ失敗: {}", e))
}

async fn record_timelapse_alliances_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    frame_id: i64,
    cached_latest_json: Option<String>,
    alliances_json: &str,
) -> Result<String, String> {
    let latest = match cached_latest_json {
        Some(json) => json,
        None => sqlx::query_scalar::<_, String>(
            r#"
            SELECT alliances_json
            FROM timelapse_alliances
            WHERE season_id = ?
            ORDER BY frame_id DESC
            LIMIT 1
            "#,
        )
        .bind(season_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| format!("タイムラプス同盟履歴取得失敗: {}", e))?
        .unwrap_or_else(|| "[]".to_string()),
    };

    if latest != alliances_json {
        sqlx::query(
            r#"
            INSERT OR REPLACE INTO timelapse_alliances (season_id, frame_id, alliances_json)
            VALUES (?, ?, ?)
            "#,
        )
        .bind(season_id)
        .bind(frame_id)
        .bind(alliances_json)
        .execute(&mut **tx)
        .await
        .map_err(|e| format!("タイムラプス同盟履歴保存失敗: {}", e))?;
        Ok(alliances_json.to_string())
    } else {
        Ok(latest)
    }
}

async fn record_timelapse_faction_colors_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    season_id: i64,
    frame_id: i64,
    cached_latest_colors: Option<HashMap<i64, i64>>,
    faction_colors_snapshot: &[(i64, i64)],
) -> Result<HashMap<i64, i64>, String> {
    let mut latest_colors = match cached_latest_colors {
        Some(map) => map,
        None => {
            let prev_rows = sqlx::query(
                r#"
                SELECT faction_id, color_id
                FROM timelapse_faction_colors
                WHERE season_id = ?
                ORDER BY faction_id ASC, frame_id ASC
                "#,
            )
            .bind(season_id)
            .fetch_all(&mut **tx)
            .await
            .map_err(|e| format!("タイムラプス勢力色履歴取得失敗: {}", e))?;
            let mut map: HashMap<i64, i64> = HashMap::with_capacity(prev_rows.len());
            for r in prev_rows {
                map.insert(r.get("faction_id"), r.get("color_id"));
            }
            map
        }
    };
    for &(fid, color_id) in faction_colors_snapshot {
        if fid <= 0 {
            continue;
        }
        if latest_colors.get(&fid).copied() != Some(color_id) {
            sqlx::query(
                r#"
                INSERT OR REPLACE INTO timelapse_faction_colors (season_id, frame_id, faction_id, color_id)
                VALUES (?, ?, ?, ?)
                "#,
            )
            .bind(season_id)
            .bind(frame_id)
            .bind(fid)
            .bind(color_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("タイムラプス勢力色履歴保存失敗: {}", e))?;
            latest_colors.insert(fid, color_id);
        }
    }
    Ok(latest_colors)
}

impl AppState {
    /// 同一TXでコミット済みの初期フルフレームをインメモリの直前撮影状態へ反映する
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_committed_initial_timelapse_state(
        &self,
        tl_guard: &mut Option<LastTimelapseState>,
        season_id: i64,
        expected_gen: u64,
        board_width: usize,
        board_height: usize,
        frame_id: i64,
        raw_arc: Arc<Vec<u8>>,
    ) {
        let capture_seq = self.next_timelapse_capture_seq();
        self.invalidate_timelapse_frames(Some(season_id));
        *tl_guard = Some(LastTimelapseState {
            season_id,
            map_generation: expected_gen,
            capture_seq,
            board_width,
            board_height,
            keyframe_id: frame_id,
            delta_count: 0,
            last_raw_bytes: raw_arc,
            latest_faction_names: HashMap::new(),
            latest_faction_colors: HashMap::new(),
            latest_alliances_json: Some("[]".to_string()),
            latest_diplomacy_state_json: None,
        });
    }

    /// 指定シーズンの未確定タイムラプス撮影キュー（timelapse_pending_captures）を
    /// 撮影順（capture_seq ASC, id ASC）で timelapse_frames へ確定する。
    /// 一時的な DB エラー時は Err を返し、未確定データを削除しない。
    pub(in crate::state) async fn drain_pending_timelapse_captures_for_season_locked(
        &self,
        tl_guard: &mut Option<LastTimelapseState>,
        target_season_id: i64,
        expected_map_gen: Option<u64>,
    ) -> Result<usize, String> {
        const PENDING_TIMELAPSE_DRAIN_BATCH_SIZE: i64 = 32;
        let effective_gen = expected_map_gen.unwrap_or_else(|| self.map_generation.load(Ordering::Acquire));
        let mut committed = 0usize;

        loop {
            let rows = sqlx::query(
                r#"
                SELECT id, season_id, map_generation, capture_seq, tick_number, board_width, board_height,
                       snapshot_gz, faction_names_json, faction_colors_json, alliances_json, max_layers, assimilation_required_ticks,
                       diplomacy_state_json, last_event_id, created_at
                FROM timelapse_pending_captures
                WHERE season_id = ?
                ORDER BY capture_seq ASC, id ASC
                LIMIT ?
                "#,
            )
            .bind(target_season_id)
            .bind(PENDING_TIMELAPSE_DRAIN_BATCH_SIZE)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("未確定タイムラプス取得失敗: {}", e))?;

            if rows.is_empty() {
                break;
            }

            for row in rows {
            let pending_id: i64 = row.get("id");
            let row_season_id: i64 = row.get("season_id");
            let row_map_gen_i64: i64 = row.get("map_generation");
            let row_capture_seq_i64: i64 = row.get("capture_seq");
            let tick_number_i64: i64 = row.get("tick_number");
            let board_width_i64: i64 = row.get("board_width");
            let board_height_i64: i64 = row.get("board_height");
            let snapshot_gz: Vec<u8> = row.get("snapshot_gz");
            let faction_names_json: String = row.get("faction_names_json");
            let faction_colors_json: String = row.get("faction_colors_json");
            let alliances_json: String = row.get("alliances_json");
            let max_layers_i64: i64 = row.get("max_layers");
            let assimilation_required_ticks_i64: i64 = row.get("assimilation_required_ticks");
            let diplomacy_state_json: String = row.get("diplomacy_state_json");
            let last_event_id_i64: i64 = row.get("last_event_id");
            let frame_last_event_id: Option<i64> = (!diplomacy_state_json.is_empty()).then_some(last_event_id_i64);
            let created_at: String = row.get("created_at");

            let row_gen_matches = match expected_map_gen {
                None => true,
                Some(gen) => u64::try_from(row_map_gen_i64).is_ok_and(|g| g == gen),
            };
            if !row_gen_matches {
                // 同一シーズン内の別盤面世代（マップ再生成前）の記録のみ破棄する
                let mut tx = begin_immediate(&self.pool)
                    .await
                    .map_err(|e| format!("旧世代未確定タイムラプス削除TX開始失敗: {}", e))?;
                sqlx::query("DELETE FROM timelapse_pending_captures WHERE id = ?")
                    .bind(pending_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("旧世代未確定タイムラプス削除失敗: {}", e))?;
                tx.commit()
                    .await
                    .map_err(|e| format!("旧世代未確定タイムラプス削除TXコミット失敗: {}", e))?;
                continue;
            }

            let capture_seq = u64::try_from(row_capture_seq_i64).unwrap_or(0);
            self.advance_timelapse_capture_seq_at_least(capture_seq);

            // 寸法・展開サイズ・gzip整合性を検証し、恒久破損は隔離して後続を全量フレームから再開する
            let validated_payload: Result<(usize, usize, Vec<u8>), String> = async {
                let bw = usize::try_from(board_width_i64)
                    .map_err(|_| format!("未確定タイムラプス盤面幅不正: {}", board_width_i64))?;
                let bh = usize::try_from(board_height_i64)
                    .map_err(|_| format!("未確定タイムラプス盤面高不正: {}", board_height_i64))?;
                let expected_raw_len = crate::timelapse::expected_board_raw_bytes(bw, bh)?;
                if snapshot_gz.is_empty() {
                    return Err("未確定タイムラプスの圧縮データが空です".to_string());
                }
                let gz_for_dec = snapshot_gz.clone();
                let raw_bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                    let out = crate::timelapse::decompress_gzip_bounded(&gz_for_dec, expected_raw_len)?;
                    if out.len() != expected_raw_len {
                        return Err(format!(
                            "未確定タイムラプスの展開サイズが盤面寸法と一致しません (got={}, expected={})",
                            out.len(),
                            expected_raw_len
                        ));
                    }
                    Ok(out)
                })
                .await
                .map_err(|e| format!("未確定タイムラプス解凍タスク失敗: {}", e))??;
                Ok((bw, bh, raw_bytes))
            }
            .await;

            let (board_width, board_height, raw_bytes) = match validated_payload {
                Ok(v) => v,
                Err(corrupt_reason) => {
                    tracing::error!(
                        "恒久破損した未確定タイムラプス撮影を隔離します (pending_id={}, season_id={}, capture_seq={}, tick={}): {}",
                        pending_id,
                        row_season_id,
                        capture_seq,
                        tick_number_i64,
                        corrupt_reason
                    );
                    // 隔離削除の DB エラーは一時障害として扱い、行を残したまま Err を返す
                    let mut tx = begin_immediate(&self.pool)
                        .await
                        .map_err(|e| format!("破損未確定タイムラプス隔離TX開始失敗: {}", e))?;
                    sqlx::query("DELETE FROM timelapse_pending_captures WHERE id = ?")
                        .bind(pending_id)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| format!("破損未確定タイムラプス隔離削除失敗: {}", e))?;
                    tx.commit()
                        .await
                        .map_err(|e| format!("破損未確定タイムラプス隔離TXコミット失敗: {}", e))?;
                    // 破損を挟んだ後続撮影は必ず全量キーフレームから再開する
                    *tl_guard = None;
                    continue;
                }
            };
            let faction_names_snapshot: Vec<(i64, String)> =
                serde_json::from_str(&faction_names_json).unwrap_or_default();
            let faction_colors_snapshot: Vec<(i64, i64)> =
                serde_json::from_str(&faction_colors_json).unwrap_or_default();
            let raw_arc = Arc::new(raw_bytes);

            // 同一世代で後続撮影が先着していても破棄せず保存する。
            // 直前状態より後ろの順序であれば差分エンコードを試み、先着済みならフルフレームをそのまま再利用する。
            let delta_base = tl_guard.as_ref().and_then(|prev| {
                if tick_number_i64 != 0
                    && prev.season_id == row_season_id
                    && prev.map_generation == effective_gen
                    && capture_seq >= prev.capture_seq
                    && prev.board_width == board_width
                    && prev.board_height == board_height
                    && prev.delta_count + 1 < crate::timelapse::TIMELAPSE_KEYFRAME_INTERVAL
                {
                    Some((prev.keyframe_id, prev.delta_count, Arc::clone(&prev.last_raw_bytes)))
                } else {
                    None
                }
            });

            let curr_for_enc = Arc::clone(&raw_arc);
            let fallback_gz = snapshot_gz;
            let (gz, encoding, keyframe_id_opt, next_delta_count, content_hash) =
                tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, i64, Option<i64>, usize, String), String> {
                    let content_hash =
                        compute_timelapse_content_hash(board_width, board_height, &curr_for_enc);
                    if let Some((kf_id, prev_delta_count, prev_raw)) = delta_base {
                        if let Some(delta_bytes) =
                            crate::timelapse::encode_delta_if_compact_with_seq(
                                &prev_raw,
                                &curr_for_enc,
                                (prev_delta_count + 1) as u32,
                            )
                        {
                            let gz = crate::timelapse::compress_gzip_fast(&delta_bytes)?;
                            return Ok((
                                gz,
                                crate::timelapse::TIMELAPSE_ENCODING_DELTA,
                                Some(kf_id),
                                prev_delta_count + 1,
                                content_hash,
                            ));
                        }
                    }
                    Ok((fallback_gz, crate::timelapse::TIMELAPSE_ENCODING_FULL, None, 0, content_hash))
                })
                .await
                .map_err(|e| format!("未確定タイムラプス圧縮タスク失敗: {}", e))??;

            let cached_latest_names: Option<HashMap<i64, String>> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == row_season_id && prev.map_generation == effective_gen)
                .map(|prev| prev.latest_faction_names.clone());
            let cached_latest_colors: Option<HashMap<i64, i64>> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == row_season_id && prev.map_generation == effective_gen)
                .map(|prev| prev.latest_faction_colors.clone());
            let cached_latest_alliances: Option<String> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == row_season_id && prev.map_generation == effective_gen)
                .and_then(|prev| prev.latest_alliances_json.clone());
            let cached_latest_diplomacy: Option<String> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == row_season_id && prev.map_generation == effective_gen)
                .and_then(|prev| prev.latest_diplomacy_state_json.clone());

            let mut tx = begin_immediate(&self.pool)
                .await
                .map_err(|e| format!("未確定タイムラプス確定TX開始失敗: {}", e))?;

            let insert_res = sqlx::query(
                r#"
                INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, max_layers, assimilation_required_ticks, content_hash, last_event_id, created_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(row_season_id)
            .bind(tick_number_i64)
            .bind(board_width_i64)
            .bind(board_height_i64)
            .bind(&gz)
            .bind(encoding)
            .bind(keyframe_id_opt)
            .bind(max_layers_i64)
            .bind(assimilation_required_ticks_i64)
            .bind(&content_hash)
            .bind(frame_last_event_id)
            .bind(&created_at)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("未確定タイムラプス確定保存失敗: {}", e))?;

            let inserted_id = insert_res.last_insert_rowid();
            let effective_kf_id = keyframe_id_opt.unwrap_or(inserted_id);

            let mut latest_names = match cached_latest_names {
                Some(map) => map,
                None => {
                    let prev_rows = sqlx::query(
                        r#"
                        SELECT faction_id, name
                        FROM timelapse_faction_names
                        WHERE season_id = ?
                        ORDER BY faction_id ASC, frame_id ASC
                        "#,
                    )
                    .bind(row_season_id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| format!("タイムラプス勢力名履歴取得失敗: {}", e))?;
                    let mut map: HashMap<i64, String> = HashMap::with_capacity(prev_rows.len());
                    for r in prev_rows {
                        map.insert(r.get("faction_id"), r.get("name"));
                    }
                    map
                }
            };
            if !faction_names_snapshot.is_empty() {
                for (fid, name) in &faction_names_snapshot {
                    if *fid <= 0 {
                        continue;
                    }
                    if latest_names.get(fid).map(String::as_str) != Some(name.as_str()) {
                        sqlx::query(
                            r#"
                            INSERT OR REPLACE INTO timelapse_faction_names (season_id, frame_id, faction_id, name)
                            VALUES (?, ?, ?, ?)
                            "#,
                        )
                        .bind(row_season_id)
                        .bind(inserted_id)
                        .bind(*fid)
                        .bind(name)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| format!("タイムラプス勢力名履歴保存失敗: {}", e))?;
                        latest_names.insert(*fid, name.clone());
                    }
                }
            }

            let latest_colors = record_timelapse_faction_colors_in_tx(
                &mut tx,
                row_season_id,
                inserted_id,
                cached_latest_colors,
                &faction_colors_snapshot,
            )
            .await?;

            let latest_alliances_json = record_timelapse_alliances_in_tx(
                &mut tx,
                row_season_id,
                inserted_id,
                cached_latest_alliances,
                &alliances_json,
            )
            .await?;
            let latest_diplomacy =
                crate::db::timelapse_diplomacy::record_diplomacy_snapshot_if_changed_in_tx(
                    &mut *tx,
                    row_season_id,
                    inserted_id,
                    cached_latest_diplomacy,
                    &diplomacy_state_json,
                )
                .await?;

            prune_excess_timelapse_frames_in_tx(
                &mut tx,
                row_season_id,
                MAX_TIMELAPSE_FRAMES_PER_SEASON,
                Some(effective_kf_id),
            )
            .await?;

            sqlx::query("DELETE FROM timelapse_pending_captures WHERE id = ?")
                .bind(pending_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("確定済みタイムラプスキュー削除失敗: {}", e))?;

            tx.commit()
                .await
                .map_err(|e| format!("未確定タイムラプス確定TXコミット失敗: {}", e))?;

            self.invalidate_timelapse_frames(Some(row_season_id));
            let should_update_state = tl_guard.as_ref().is_none_or(|prev| {
                prev.season_id != row_season_id
                    || prev.map_generation != effective_gen
                    || capture_seq >= prev.capture_seq
            });
            if should_update_state {
                *tl_guard = Some(LastTimelapseState {
                    season_id: row_season_id,
                    map_generation: effective_gen,
                    capture_seq,
                    board_width,
                    board_height,
                    keyframe_id: effective_kf_id,
                    delta_count: next_delta_count,
                    last_raw_bytes: raw_arc,
                    latest_faction_names: latest_names,
                    latest_faction_colors: latest_colors,
                    latest_alliances_json: Some(latest_alliances_json),
                    latest_diplomacy_state_json: latest_diplomacy,
                });
            }
            committed += 1;
            }
        }
        Ok(committed)
    }

    /// 現行シーズンの未確定タイムラプス撮影キュー（timelapse_pending_captures）を撮影順で確定する。
    pub(in crate::state) async fn drain_pending_timelapse_captures_locked(
        &self,
        tl_guard: &mut Option<LastTimelapseState>,
        ignore_map_gen_on_startup: bool,
    ) -> Result<usize, String> {
        let current_season = self.current_season_id();
        let ignore_gen = ignore_map_gen_on_startup
            || self.startup_timelapse_recovery_pending.load(Ordering::Acquire);
        let expected_gen = if ignore_gen {
            None
        } else {
            Some(self.map_generation.load(Ordering::Acquire))
        };
        let res = self
            .drain_pending_timelapse_captures_for_season_locked(
                tl_guard,
                current_season,
                expected_gen,
            )
            .await;
        if res.is_ok() {
            self.startup_timelapse_recovery_pending
                .store(false, Ordering::Release);
        }
        res
    }

    /// 起動時のシーズン切替前に旧シーズンの未確定タイムラプス撮影キューを順序どおりに確定する
    pub(crate) async fn drain_pending_timelapse_captures_for_season_on_startup(
        &self,
        season_id: i64,
    ) -> Result<usize, String> {
        let mut tl_guard = self.timelapse_write_lock.lock().await;
        self.drain_pending_timelapse_captures_for_season_locked(&mut tl_guard, season_id, None)
            .await
    }

    /// 未確定タイムラプス撮影キューをリトライ付きで確定する
    pub(crate) async fn drain_pending_timelapse_captures(&self) -> Result<usize, String> {
        const RETRY_DELAYS_MS: [Option<u64>; 3] = [Some(100), Some(300), None];
        let mut last_err = None;
        for delay_ms in RETRY_DELAYS_MS {
            let mut tl_guard = self.timelapse_write_lock.lock().await;
            match self.drain_pending_timelapse_captures_locked(&mut tl_guard, false).await {
                Ok(n) => return Ok(n),
                Err(e) => {
                    if super::parse_admin_auth_err(&e).is_some() {
                        return Err(e);
                    }
                    last_err = Some(e);
                    if let Some(ms) = delay_ms {
                        drop(tl_guard);
                        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "未確定タイムラプス確定に失敗しました".to_string()))
    }

    /// 起動時の未確定タイムラプス復旧待ち中は、新規撮影連番を採番する前に
    /// DB上の既存キューの最大 capture_seq まで連番を引き上げる（取得失敗時はエラー）
    pub(in crate::state) async fn ensure_timelapse_capture_seq_synced_for_season(
        &self,
        season_id: i64,
    ) -> Result<(), String> {
        if !self.startup_timelapse_recovery_pending.load(Ordering::Acquire) {
            return Ok(());
        }
        let max_seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(capture_seq), 0) FROM timelapse_pending_captures WHERE season_id = ?",
        )
        .bind(season_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("未確定タイムラプス最大連番取得失敗: {}", e))?;
        if let Ok(seq_u64) = u64::try_from(max_seq) {
            self.advance_timelapse_capture_seq_at_least(seq_u64);
        }
        Ok(())
    }

    /// 起動時の既存シーズン再開時に未確定タイムラプス撮影キューを復旧確定する
    pub(crate) async fn recover_pending_timelapse_captures_on_startup(&self) -> Result<usize, String> {
        let current_season = self.current_season_id();
        // 復元途中で一時失敗しても後続の新規撮影番号が復元済み番号を下回らないよう先に上限まで進める
        if let Ok(max_seq) = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(MAX(capture_seq), 0) FROM timelapse_pending_captures WHERE season_id = ?",
        )
        .bind(current_season)
        .fetch_one(&self.pool)
        .await
        {
            if let Ok(seq_u64) = u64::try_from(max_seq) {
                self.advance_timelapse_capture_seq_at_least(seq_u64);
            }
        }
        let mut tl_guard = self.timelapse_write_lock.lock().await;
        let res = self.drain_pending_timelapse_captures_locked(&mut tl_guard, true).await;
        if res.is_err() {
            // 一時失敗時に通常撮影の世代不一致判定で同じ盤面の未確定フレームが消えないよう保持する
            self.startup_timelapse_recovery_pending
                .store(true, Ordering::Release);
        }
        res
    }

    /// タイムラプスフレームを timelapse_write_lock 保持下でキーフレームまたは変更セル差分へ gzip 圧縮し、
    /// 保存したTick番号を返す。世代や撮影順が古く破棄した場合は None。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn save_timelapse_frame_guarded_with_seq(
        &self,
        season_id: i64,
        tick_number: u32,
        expected_gen: u64,
        capture_seq: u64,
        board_width: usize,
        board_height: usize,
        raw_bytes: Vec<u8>,
        faction_names_snapshot: &[(i64, String)],
    ) -> Result<Option<u32>, String> {
        let rules = self.current_game_rules();
        self.save_timelapse_frame_guarded_with_metadata(
            season_id,
            tick_number,
            expected_gen,
            capture_seq,
            board_width,
            board_height,
            raw_bytes,
            faction_names_snapshot,
            &[],
            rules.max_layers,
            rules.assimilation_required_ticks,
        )
        .await
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(in crate::state) async fn save_timelapse_frame_guarded_with_metadata(
        &self,
        season_id: i64,
        tick_number: u32,
        expected_gen: u64,
        capture_seq: u64,
        board_width: usize,
        board_height: usize,
        raw_bytes: Vec<u8>,
        faction_names_snapshot: &[(i64, String)],
        faction_colors_snapshot: &[(i64, i64)],
        max_layers: u8,
        assimilation_required_ticks: u8,
    ) -> Result<Option<u32>, String> {
        self.save_timelapse_frame_guarded_with_metadata_and_session(
            season_id,
            tick_number,
            expected_gen,
            capture_seq,
            board_width,
            board_height,
            raw_bytes,
            faction_names_snapshot,
            faction_colors_snapshot,
            "[]",
            max_layers,
            assimilation_required_ticks,
            None,
            None,
            None,
            None,
        )
        .await
        .map(|opt| opt.map(|(tick, _)| tick))
    }

    #[allow(clippy::too_many_arguments)]
    async fn save_timelapse_frame_guarded_with_metadata_and_session(
        &self,
        season_id: i64,
        tick_number: u32,
        expected_gen: u64,
        capture_seq: u64,
        board_width: usize,
        board_height: usize,
        raw_bytes: Vec<u8>,
        faction_names_snapshot: &[(i64, String)],
        faction_colors_snapshot: &[(i64, i64)],
        alliances_json: &str,
        max_layers: u8,
        assimilation_required_ticks: u8,
        diplomacy_snapshot: Option<(&str, i64)>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
        operation_id: Option<&str>,
        entity_generation_label: Option<&str>,
    ) -> Result<Option<(u32, bool)>, String> {
        let raw_arc = Arc::new(raw_bytes);

        // DB 一時エラー（SQLITE_BUSY 等）に備え、最大3回リトライする
        const RETRY_DELAYS_MS: [Option<u64>; 3] = [Some(100), Some(300), None];
        let mut last_err = None;
        for delay_ms in RETRY_DELAYS_MS {
            let mut tl_guard = self.timelapse_write_lock.lock().await;
            if self.current_season_id() != season_id
                || self.map_generation.load(Ordering::Acquire) != expected_gen
            {
                // 保存完了前にシーズン遷移またはマップ再生成が発生したため旧フレームを破棄する
                return Ok(None);
            }
            // 後続撮影が先着した場合でも同一世代の未確定Tick撮影を先に確定して欠落・順序逆転を防ぐ
            if let Err(e) = self.drain_pending_timelapse_captures_locked(&mut tl_guard, false).await {
                last_err = Some(e);
                if let Some(ms) = delay_ms {
                    drop(tl_guard);
                    #[cfg(test)]
                    if let Some(err) = last_err.as_deref() {
                        self.record_timelapse_save_retry(err);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                }
                continue;
            }
            if tl_guard.as_ref().is_some_and(|prev| {
                prev.season_id == season_id
                    && prev.map_generation == expected_gen
                    && capture_seq < prev.capture_seq
            }) {
                // リトライ待機中により新しい撮影シーケンスが先に保存されたため、時系列逆転を防ぎ破棄する
                return Ok(None);
            }

            // 直前フレームと同一シーズン・世代・盤面サイズかつキーフレーム間隔以内であれば差分エンコードを試行する
            let delta_base = tl_guard.as_ref().and_then(|prev| {
                if tick_number != 0
                    && prev.season_id == season_id
                    && prev.map_generation == expected_gen
                    && prev.board_width == board_width
                    && prev.board_height == board_height
                    && prev.delta_count + 1 < crate::timelapse::TIMELAPSE_KEYFRAME_INTERVAL
                {
                    Some((prev.keyframe_id, prev.delta_count, Arc::clone(&prev.last_raw_bytes)))
                } else {
                    None
                }
            });

            let curr_for_enc = Arc::clone(&raw_arc);
            let encoded = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, i64, Option<i64>, usize, String), String> {
                let content_hash =
                    compute_timelapse_content_hash(board_width, board_height, &curr_for_enc);
                if let Some((kf_id, prev_delta_count, prev_raw)) = delta_base {
                    if let Some(delta_bytes) =
                        crate::timelapse::encode_delta_if_compact_with_seq(
                            &prev_raw,
                            &curr_for_enc,
                            (prev_delta_count + 1) as u32,
                        )
                    {
                        let gz = crate::timelapse::compress_gzip_fast(&delta_bytes)?;
                        return Ok((
                            gz,
                            crate::timelapse::TIMELAPSE_ENCODING_DELTA,
                            Some(kf_id),
                            prev_delta_count + 1,
                            content_hash,
                        ));
                    }
                }
                let gz = crate::timelapse::compress_gzip_fast(&curr_for_enc)?;
                Ok((gz, crate::timelapse::TIMELAPSE_ENCODING_FULL, None, 0, content_hash))
            })
            .await
            .map_err(|e| format!("タイムラプス圧縮タスク失敗: {}", e))??;

            let (gz, encoding, keyframe_id_opt, next_delta_count, content_hash) = encoded;

            let cached_latest_names: Option<HashMap<i64, String>> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == season_id && prev.map_generation == expected_gen)
                .map(|prev| prev.latest_faction_names.clone());
            let cached_latest_colors: Option<HashMap<i64, i64>> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == season_id && prev.map_generation == expected_gen)
                .map(|prev| prev.latest_faction_colors.clone());
            let cached_latest_alliances: Option<String> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == season_id && prev.map_generation == expected_gen)
                .and_then(|prev| prev.latest_alliances_json.clone());
            let cached_latest_diplomacy: Option<String> = tl_guard
                .as_ref()
                .filter(|prev| prev.season_id == season_id && prev.map_generation == expected_gen)
                .and_then(|prev| prev.latest_diplomacy_state_json.clone());

            let res: Result<(i64, u32, bool, HashMap<i64, String>, HashMap<i64, i64>, String, Option<String>), String> = async {
                let now = now_rfc3339();
                let mut tx = begin_immediate(&self.pool)
                    .await
                    .map_err(|e| format!("タイムラプス保存TX開始失敗: {}", e))?;
                if let Some(session) = admin_session {
                    crate::api::admin::verify_admin_write_session_in_tx_status(
                        &mut tx, self, session,
                    )
                    .await
                    .map_err(super::admin_auth_err_to_string)?;
                }

                // 同一操作IDが既に確定していれば再撮影せず元の記録結果を返す
                if let Some(op_id) = operation_id {
                    let existing: Option<(String, String, i64)> = sqlx::query_as(
                        "SELECT admin_id, entity_generation, tick_number FROM admin_timelapse_capture_ops WHERE operation_id = ?",
                    )
                    .bind(op_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| format!("タイムラプス撮影操作履歴確認失敗: {}", e))?;
                    if let Some((saved_admin, saved_gen, saved_tick)) = existing {
                        let req_admin = admin_session.map(|s| s.admin_id.as_str()).unwrap_or_default();
                        let req_gen_mismatch = entity_generation_label
                            .is_some_and(|g| !g.is_empty() && g != saved_gen);
                        if saved_admin != req_admin || req_gen_mismatch {
                            return Err("409:同じ操作IDが異なる内容・世代・管理者の撮影に既に使用されています".to_string());
                        }
                        return Ok((0, saved_tick.max(0) as u32, true, HashMap::new(), HashMap::new(), String::new(), None));
                    }
                }

                let (dip_json_owned, frame_last_event_id) = match diplomacy_snapshot {
                    Some((json, ev_id)) => (json.to_string(), Some(ev_id)),
                    None => {
                        let json = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(
                            &mut *tx,
                            season_id,
                            tick_number as i64,
                        )
                        .await?;
                        let ev_id = crate::db::timelapse_diplomacy::latest_timelapse_event_id_in_tx(
                            &mut *tx,
                            season_id,
                        )
                        .await?;
                        (json, Some(ev_id))
                    }
                };

                let insert_res = sqlx::query(
                    r#"
                    INSERT INTO timelapse_frames (season_id, tick_number, board_width, board_height, snapshot_gz, encoding, keyframe_id, max_layers, assimilation_required_ticks, content_hash, last_event_id, created_at)
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    "#,
                )
                .bind(season_id)
                .bind(tick_number as i64)
                .bind(board_width as i64)
                .bind(board_height as i64)
                .bind(&gz)
                .bind(encoding)
                .bind(keyframe_id_opt)
                .bind(max_layers as i64)
                .bind(assimilation_required_ticks as i64)
                .bind(&content_hash)
                .bind(frame_last_event_id)
                .bind(&now)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("タイムラプス保存失敗: {}", e))?;

                let inserted_id = insert_res.last_insert_rowid();
                let effective_kf_id = keyframe_id_opt.unwrap_or(inserted_id);

                // フレーム保存時点の勢力名スナップショットを直近記録名と比較し、初回・改名分のみ追記する
                let mut latest_names = match cached_latest_names {
                    Some(map) => map,
                    None => {
                        let prev_rows = sqlx::query(
                            r#"
                            SELECT faction_id, name
                            FROM timelapse_faction_names
                            WHERE season_id = ?
                            ORDER BY faction_id ASC, frame_id ASC
                            "#,
                        )
                        .bind(season_id)
                        .fetch_all(&mut *tx)
                        .await
                        .map_err(|e| format!("タイムラプス勢力名履歴取得失敗: {}", e))?;
                        let mut map: HashMap<i64, String> = HashMap::with_capacity(prev_rows.len());
                        for r in prev_rows {
                            map.insert(r.get("faction_id"), r.get("name"));
                        }
                        map
                    }
                };
                if !faction_names_snapshot.is_empty() {
                    for (fid, name) in faction_names_snapshot {
                        if *fid <= 0 {
                            continue;
                        }
                        if latest_names.get(fid).map(String::as_str) != Some(name.as_str()) {
                            sqlx::query(
                                r#"
                                INSERT OR REPLACE INTO timelapse_faction_names (season_id, frame_id, faction_id, name)
                                VALUES (?, ?, ?, ?)
                                "#,
                            )
                            .bind(season_id)
                            .bind(inserted_id)
                            .bind(*fid)
                            .bind(name)
                            .execute(&mut *tx)
                            .await
                            .map_err(|e| format!("タイムラプス勢力名履歴保存失敗: {}", e))?;
                            latest_names.insert(*fid, name.clone());
                        }
                    }
                }

                let latest_colors = record_timelapse_faction_colors_in_tx(
                    &mut tx,
                    season_id,
                    inserted_id,
                    cached_latest_colors,
                    faction_colors_snapshot,
                )
                .await?;

                let latest_alliances_json = record_timelapse_alliances_in_tx(
                    &mut tx,
                    season_id,
                    inserted_id,
                    cached_latest_alliances,
                    alliances_json,
                )
                .await?;
                let latest_diplomacy =
                    crate::db::timelapse_diplomacy::record_diplomacy_snapshot_if_changed_in_tx(
                        &mut *tx,
                        season_id,
                        inserted_id,
                        cached_latest_diplomacy,
                        &dip_json_owned,
                    )
                    .await?;

                // 安全弁上限を超えた場合のみ、初期フレームと最新キーフレーム群を保護して GOP 単位で削除する
                prune_excess_timelapse_frames_in_tx(
                    &mut tx,
                    season_id,
                    MAX_TIMELAPSE_FRAMES_PER_SEASON,
                    Some(effective_kf_id),
                )
                .await?;

                if let Some(op_id) = operation_id {
                    let admin_id_val = admin_session.map(|s| s.admin_id.as_str()).unwrap_or_default();
                    let fallback_gen = expected_gen.to_string();
                    let entity_gen_val = entity_generation_label.unwrap_or(&fallback_gen);
                    sqlx::query(
                        "INSERT INTO admin_timelapse_capture_ops (operation_id, admin_id, season_id, entity_generation, tick_number, frame_id, created_at_unix) VALUES (?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(op_id)
                    .bind(admin_id_val)
                    .bind(season_id)
                    .bind(entity_gen_val)
                    .bind(tick_number as i64)
                    .bind(inserted_id)
                    .bind(Utc::now().timestamp())
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("タイムラプス撮影操作履歴保存失敗: {}", e))?;
                }

                tx.commit()
                    .await
                    .map_err(|e| format!("タイムラプス保存TXコミット失敗: {}", e))?;
                Ok((inserted_id, tick_number, false, latest_names, latest_colors, latest_alliances_json, latest_diplomacy))
            }
            .await;

            match res {
                Ok((_, recorded_tick, true, _, _, _, _)) => {
                    return Ok(Some((recorded_tick, true)));
                }
                Ok((inserted_id, recorded_tick, false, latest_names, latest_colors, latest_alliances_json, latest_diplomacy)) => {
                    self.invalidate_timelapse_frames(Some(season_id));
                    let effective_kf_id = keyframe_id_opt.unwrap_or(inserted_id);
                    *tl_guard = Some(LastTimelapseState {
                        season_id,
                        map_generation: expected_gen,
                        capture_seq,
                        board_width,
                        board_height,
                        keyframe_id: effective_kf_id,
                        delta_count: next_delta_count,
                        last_raw_bytes: raw_arc,
                        latest_faction_names: latest_names,
                        latest_faction_colors: latest_colors,
                        latest_alliances_json: Some(latest_alliances_json),
                        latest_diplomacy_state_json: latest_diplomacy,
                    });
                    return Ok(Some((recorded_tick, false)));
                }
                Err(e) => {
                    if super::parse_admin_auth_err(&e).is_some() {
                        return Err(e);
                    }
                    last_err = Some(e);
                    if let Some(ms) = delay_ms {
                        drop(tl_guard);
                        #[cfg(test)]
                        if let Some(err) = last_err.as_deref() {
                            self.record_timelapse_save_retry(err);
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "タイムラプス保存に失敗しました".to_string()))
    }

    /// タイムラプスフレームを新規シーケンス採番付きで保存する（テスト・単発呼び出し用）
    #[cfg(test)]
    pub(in crate::state) async fn save_timelapse_frame_guarded(
        &self,
        season_id: i64,
        tick_number: u32,
        expected_gen: u64,
        board_width: usize,
        board_height: usize,
        raw_bytes: Vec<u8>,
        faction_names_snapshot: &[(i64, String)],
    ) -> Result<Option<u32>, String> {
        let capture_seq = self.next_timelapse_capture_seq();
        self.save_timelapse_frame_guarded_with_seq(
            season_id,
            tick_number,
            expected_gen,
            capture_seq,
            board_width,
            board_height,
            raw_bytes,
            faction_names_snapshot,
        )
        .await
    }

    /// action_mutex 内で現在の盤面・世代情報・勢力名/色・描画ルールを原子取得し、ロック外でタイムラプスフレームを保存する共通処理
    async fn capture_timelapse_frame_inner(
        &self,
        tick_number_override: Option<u32>,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
        expected_generation: Option<&str>,
        operation_id: Option<&str>,
    ) -> Result<Option<(u32, bool)>, String> {
        let (season_id, tick_num, expected_gen, capture_seq, board_width, board_height, raw_bytes, faction_names, faction_colors, alliances_json, max_layers, assimilation_required_ticks, diplomacy_state_json, last_event_id) = {
            #[cfg(test)]
            self.record_admin_lock_wait();
            let _action_guard = self.action_mutex.lock().await;
            if let Some(session) = admin_session {
                crate::api::admin::verify_admin_write_session_status(self, session)
                    .await
                    .map_err(super::admin_auth_err_to_string)?;
            }
            if let Some(expected) = expected_generation {
                let current = self.current_entity_generation().await
                    .map_err(|e| format!("撮影対象の盤面世代取得失敗: {}", e))?;
                if current != expected {
                    return Ok(None);
                }
            }
            let season_id = self.current_season_id();
            let tick_num = tick_number_override.unwrap_or_else(|| self.current_tick_number());
            let expected_gen = self.map_generation.load(Ordering::Acquire);
            self.ensure_timelapse_capture_seq_synced_for_season(season_id)
                .await?;
            let capture_seq = self.next_timelapse_capture_seq();
            let rules = self.current_game_rules();
            let board = Arc::clone(&self.board);
            let (board_width, board_height, raw_bytes) = tokio::task::spawn_blocking(move || {
                let board = board.read();
                (board.width, board.height, board.as_bytes_le().into_owned())
            }).await.map_err(|e| format!("タイムラプス盤面抽出失敗: {e}"))?;
            let faction_rows: Vec<(i64, String, i64)> = sqlx::query_as(
                "SELECT id, name, color_id FROM factions WHERE season_id = ? ORDER BY id ASC",
            )
            .bind(season_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("タイムラプス用勢力情報取得失敗: {}", e))?;
            let mut faction_names = Vec::with_capacity(faction_rows.len());
            let mut faction_colors = Vec::with_capacity(faction_rows.len());
            for (fid, name, color_id) in faction_rows {
                faction_names.push((fid, name));
                faction_colors.push((fid, color_id));
            }
            let alliances_json = fetch_alliances_snapshot_json(&self.pool, season_id).await?;
            let (diplomacy_state_json, last_event_id) = {
                let mut conn = self.pool.acquire().await
                    .map_err(|e| format!("タイムラプス外交取得接続失敗: {e}"))?;
                let json = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(
                    &mut conn,
                    season_id,
                    tick_num as i64,
                )
                .await?;
                let ev_id = crate::db::timelapse_diplomacy::latest_timelapse_event_id_in_tx(
                    &mut conn,
                    season_id,
                )
                .await?;
                (json, ev_id)
            };
            (
                season_id,
                tick_num,
                expected_gen,
                capture_seq,
                board_width,
                board_height,
                raw_bytes,
                faction_names,
                faction_colors,
                alliances_json,
                rules.max_layers,
                rules.assimilation_required_ticks,
                diplomacy_state_json,
                last_event_id,
            )
        };
        self.save_timelapse_frame_guarded_with_metadata_and_session(
            season_id,
            tick_num,
            expected_gen,
            capture_seq,
            board_width,
            board_height,
            raw_bytes,
            &faction_names,
            &faction_colors,
            &alliances_json,
            max_layers,
            assimilation_required_ticks,
            Some((&diplomacy_state_json, last_event_id)),
            admin_session,
            operation_id,
            expected_generation,
        )
        .await
    }

    /// 管理者セッション再認可付きのタイムラプス手動撮影（操作IDによるべき等再照会対応）
    pub(crate) async fn capture_timelapse_frame_current_with_op(
        &self,
        admin_session: Option<&crate::api::admin::AdminSessionGuard>,
        expected_generation: Option<&str>,
        operation_id: Option<&str>,
    ) -> Result<Option<(u32, bool)>, String> {
        self.capture_timelapse_frame_inner(None, admin_session, expected_generation, operation_id)
            .await
    }

    /// 現在の盤面スナップショットをタイムラプスフレームとして保存する（テスト用）
    #[cfg(test)]
    pub async fn capture_timelapse_frame(&self, tick_number: u32) -> Result<(), String> {
        self.capture_timelapse_frame_inner(Some(tick_number), None, None, None)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn both_recording_rosters_skip_extinct_leaders_before_first_tick() {
    let pool = crate::db::init_memory_db().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "INSERT INTO factions(id,season_id,name,color_id,leader_user_id,created_at,is_extinct) VALUES
          (1,1,'X',1,1,'x',1),(2,1,'A',2,2,'x',0),(3,1,'Y',3,3,'x',1)",
        "INSERT INTO alliances(id,season_id,name,color_id) VALUES(1,1,'同盟',1),(2,1,'消滅',2)",
        "INSERT INTO alliance_members(season_id,alliance_id,faction_id) VALUES(1,1,1),(1,1,2),(1,2,3)",
    ] { sqlx::query(sql).execute(&mut *tx).await.unwrap(); }
    let roster = fetch_alliances_snapshot_json(&mut *tx, 1).await.unwrap();
    let snapshot = crate::db::timelapse_diplomacy::capture_diplomacy_snapshot_json_in_tx(&mut tx, 1, 0).await.unwrap();
    let expected = serde_json::json!([{"id":1,"name":"同盟","color_id":1,"members":[2]}]);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&roster).unwrap(), expected);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&snapshot).unwrap()["alliances"], expected);
}

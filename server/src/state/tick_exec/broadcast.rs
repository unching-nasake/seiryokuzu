use super::super::*;
use rayon::prelude::*;

/// 保存 ID とバイト列の対応順を保ち、単一種類に変更が集中した場合も分割する。
fn collect_chunks(
    ids: &[usize],
    extract: impl Fn(usize) -> Vec<u8> + Sync,
) -> Vec<(usize, Vec<u8>)> {
    let encode = |&id: &usize| (id, extract(id));
    if crate::board::should_use_parallel_scan(ids.len() * crate::board::CHUNK_CELL_COUNT) {
        ids.par_iter().with_min_len(4).map(encode).collect()
    } else {
        ids.iter().map(encode).collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SnapshotMode {
    Cached,
    Serial,
    Parallel,
}

struct EncodedTick {
    chunk_payloads: Vec<(usize, Vec<u8>)>,
    painter_chunk_payloads: Vec<(usize, Vec<u8>)>,
    dev_chunk_payloads: Vec<(usize, Vec<u8>)>,
    tl_snapshot_gz: Vec<u8>,
    mode: SnapshotMode,
}

/// 確定済みの盤面だけを参照し、呼び出し元の Rayon プールで保存データを生成する。
fn encode_tick(
    board_width: usize,
    board_height: usize,
    final_cells: &[crate::board::Cell],
    final_painters: &[u32],
    final_development: &[u8],
    (saved_chunk_ids, saved_painter_chunk_ids, saved_dev_chunk_ids): (&[usize], &[usize], &[usize]),
    cached: Option<&[u8]>,
) -> Result<EncodedTick, String> {
    let chunks_x = board_width / CHUNK_SIZE;
    let chunks_y = board_height / CHUNK_SIZE;
    let extract_chunks = || {
        let board_chunks = || collect_chunks(saved_chunk_ids, |cid| {
            Board::extract_chunk_bytes_from_cells(
                board_width, chunks_x, chunks_y, final_cells, cid,
            )
        });
        let painters = || collect_chunks(saved_painter_chunk_ids, |cid| {
            Board::extract_painter_chunk_bytes_from_slice(
                board_width, chunks_x, chunks_y, final_painters, cid,
            )
        });
        let development = || collect_chunks(saved_dev_chunk_ids, |cid| {
            Board::extract_development_chunk_bytes_from_slice(
                board_width, chunks_x, chunks_y, final_development, cid,
            )
        });
        let count = saved_chunk_ids.len() + saved_painter_chunk_ids.len()
            + saved_dev_chunk_ids.len();
        if crate::board::should_use_parallel_scan(final_cells.len())
            && count * crate::board::CHUNK_CELL_COUNT >= crate::board::PARALLEL_SCAN_MIN_CELLS
        {
            let (cells, (painter, dev)) = rayon::join(board_chunks, || {
                rayon::join(painters, development)
            });
            (cells, painter, dev)
        } else {
            (board_chunks(), painters(), development())
        }
    };
    let compress = || {
        let raw = Board::cells_to_bytes_le(final_cells);
        crate::timelapse::compress_gzip_fast(&raw)
    };
    // キャッシュ再利用時と抽出対象なしの場合は圧縮と抽出を並行しない。
    let has_chunks = !saved_chunk_ids.is_empty()
        || !saved_painter_chunk_ids.is_empty()
        || !saved_dev_chunk_ids.is_empty();
    let (chunks, tl_snapshot_gz, mode) = if let Some(gz) = cached {
        (extract_chunks(), gz.to_vec(), SnapshotMode::Cached)
    } else if has_chunks && crate::board::should_use_parallel_scan(final_cells.len()) {
        let (gz, chunks) = rayon::join(compress, extract_chunks);
        (chunks, gz?, SnapshotMode::Parallel)
    } else {
        (extract_chunks(), compress()?, SnapshotMode::Serial)
    };
    let (chunk_payloads, painter_chunk_payloads, dev_chunk_payloads) = chunks;
    Ok(EncodedTick {
        chunk_payloads,
        painter_chunk_payloads,
        dev_chunk_payloads,
        tl_snapshot_gz,
        mode,
    })
}

#[cfg(test)]
mod tests;

/// ティック永続化・タイムラプス保存向けに抽出した盤面・チャンク出力一式
pub(super) struct PreparedTickPayloads {
    pub(super) final_cells: Vec<crate::board::Cell>,
    pub(super) final_painters: Vec<u32>,
    pub(super) final_development: Vec<u8>,
    pub(super) index_chunk_ids: Vec<usize>,
    pub(super) saved_chunk_ids: Vec<usize>,
    pub(super) saved_painter_chunk_ids: Vec<usize>,
    pub(super) saved_dev_chunk_ids: Vec<usize>,
    pub(super) chunk_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) painter_chunk_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) dev_chunk_payloads: Vec<(usize, Vec<u8>)>,
    pub(super) tl_snapshot_gz: Vec<u8>,
}

impl AppState {
    /// ティック確定後の滅亡通知・盤面差分・フェーズ同期・外交/包囲/自動塗りイベントを順序通りに配信する。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn broadcast_tick_commit_events(
        &self,
        season_id: i64,
        expected_gen: u64,
        clock_ticks: i64,
        tick_num: u32,
        phase: crate::state::SeasonPhase,
        next_tick: i64,
        is_manual: bool,
        should_auto_freeze: bool,
        is_boundary: bool,
        will_settle: bool,
        settlement_deltas: &std::collections::HashMap<u16, i64>,
        should_refill_ap: bool,
        next_settlement_elapsed: u16,
        next_boost: bool,
        has_point_updates: bool,
        charged_factions: &[i64],
        point_settlement_interval_ticks: u16,
        tick_interval_minutes: u32,
        start_ver: Option<u64>,
        dev_ver: Option<u64>,
        dev_diffs: &[(u16, u16, u8)],
        report: &crate::tick::TickBoardReport,
        newly_extinct_logs: Vec<(i64, String, u16, &'static str)>,
        newly_extinct_factions: &[i64],
        faction_names: &HashMap<u16, String>,
        faction_colors_for_tick: &HashMap<u16, u8>,
        extinct_member_uids: &HashMap<i64, Vec<i64>>,
        extinct_fid_set: &HashSet<i64>,
        expired_truce_infos: Vec<super::tx::ExpiredTruce>,
        expired_protection_infos: Vec<(i64, String, Vec<i64>)>,
        ceasefires: Vec<crate::db::ceasefires::Notice>,
        encircled_victim_infos: &[super::tx::EncircledVictimInfo],
        auto_cancelled_cessions: &[crate::api::AutoCancelledCession],
        auto_user_updates: Vec<AutoPaintUserUpdate>,
        alerts: Vec<super::commit::TickAlert>,
    ) {
        // イベント順序逆転を防ぐため、滅亡通知・分割差分・tick_sync・各種イベントのブロードキャストを action_mutex 解放前（タイムラプス保存前）に実行する
        // 1. 新たに滅亡（解散）した勢力のクールダウン削除・faction_extinct ブロードキャスト（cell_diff / hourly_tick より先行）
        self.broadcast_extinct_factions(
            tick_num,
            newly_extinct_logs,
            faction_names,
            extinct_member_uids,
        );

        // 2. 盤面差分または再同期通知
        let mut sent_resync = false;
        if let Some(sv) = start_ver {
            if report.changed_cells.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                sent_resync = true;
                self.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
            } else {
                for (i, chunk) in report.changed_cells.chunks(4000).enumerate() {
                    let ver = sv + i as u64;
                    self.broadcast_diff_frame(encode_cell_diff_batch(ver, chunk));
                }
            }
        }
        if let Some(dv) = dev_ver {
            if dev_diffs.len() > crate::protocol::BOARD_DIFF_RESYNC_THRESHOLD {
                if !sent_resync {
                    self.broadcast_event_frame(encode_event_json(r#"{"type":"resync_required"}"#));
                }
            } else {
                self.broadcast_diff_frame(crate::protocol::encode_dev_diff_batch(dv, dev_diffs));
            }
        }

        // 3. フェーズ・ティック同期通知
        // Tick補充・自動塗りで変動したAPの確定順を塗り・管理者変更と共有するため、通知前に版を進める
        let tick_ap_version = self.next_global_ap_version();
        if should_auto_freeze || is_boundary {
            self.broadcast_phase_sync(phase, tick_num, AP_UNCHANGED, next_tick, season_id);
        } else {
            self.broadcast_tick_sync(phase, tick_num, AP_UNCHANGED, next_tick, season_id);
        }

        // 4. ティック完了イベント・停戦期間満了・設立後保護期間満了通知
        // 決算や外交の変化を伴うTickは従来どおり全体を同期する。
        let charge_only = !charged_factions.is_empty() && !will_settle && !has_point_updates
            && newly_extinct_factions.is_empty() && expired_truce_infos.is_empty()
            && expired_protection_infos.is_empty() && ceasefires.is_empty()
            && auto_cancelled_cessions.is_empty();
        self.broadcast_tick_and_diplomacy_events(
                season_id,
                expected_gen,
                clock_ticks,
                tick_num,
                is_manual,
                report.promoted_cores,
                report.expired_old_cores,
                report.encircled_captures,
                report.supply_cut_abandons,
                will_settle,
                settlement_deltas,
                point_settlement_interval_ticks,
                next_settlement_elapsed,
                newly_extinct_factions,
                expired_truce_infos,
                expired_protection_infos,
                !ceasefires.is_empty(),
                should_refill_ap,
                tick_interval_minutes,
                next_boost,
                tick_ap_version,
                charge_only,
            );
        if will_settle || has_point_updates {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"faction_points_updated"}"#));
        } else if let Some(fid) = charged_factions.first() {
            let event = serde_json::json!({
                "type": "faction_points_updated", "faction_id": fid,
                "affected_faction_ids": charged_factions,
            });
            self.broadcast_event_frame(encode_event_json(&event.to_string()));
        }

        if ceasefires.iter().any(|n| n.alliance_changed) {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"alliance_changed"}"#));
        }
        let any_protectorate_changed = ceasefires.iter().any(|n| n.protectorate_changed);
        for (index, notice) in ceasefires.into_iter().enumerate() {
            // 所属に変化がない停戦は当事者の外交情報だけ再取得し、第三国の開戦確認を維持する。
            if notice.ban_changed && !notice.alliance_changed {
                self.send_event_to_users(&notice.users, encode_event_json(
                    r#"{"type":"alliance_changed","scope_changed":false}"#));
            }
            if let Some(pair) = notice.pair {
                self.ceasefire_accept_cooldown.insert(pair, Instant::now());
            }
            self.send_event_to_users(&notice.users, encode_event_json(&serde_json::json!({
                "type":"campaign_notice","kind":"ceasefire","push_target":true,"title":notice.title,"message":notice.body,
                "expired_offer_from":notice.expired_offer.map(|(from, _)| from),
                "expired_offer_to":notice.expired_offer.map(|(_, to)| to),
            }).to_string()));
            self.enqueue_push_to_users(&notice.users, notice.title, notice.body.clone(), "ceasefire",
                format!("cf-{tick_num}-{index}"));
        }
        if any_protectorate_changed {
            self.broadcast_event_frame(encode_event_json(r#"{"type":"protectorate_changed"}"#));
        }

        // 4.5. 包囲陥落の被害勢力メンバーへリアルタイム WS 通知と Web Push を配信し、全クライアントへ演出イベントを配信する
        self.dispatch_encirclement_captured_events(tick_num, encircled_victim_infos);
        self.broadcast_encirclement_collapsed_events(
            tick_num,
            &report.encirclement_capture_details,
            faction_colors_for_tick,
        );

        // 4.6. ティック内の盤面変化で対象領土がすべて失われた割譲提案・要求の自動解消イベントと権限持ち通知を配信する
        crate::api::dispatch_auto_cancelled_cessions_live(self, auto_cancelled_cessions);

        // 5. 自動塗りで1回以上塗抹（拡張・重ね塗り・自動色合わせ）したプレイヤー本人へ実行結果を通知する（同一Tickで滅亡した勢力メンバーは除外）
        self.dispatch_auto_paint_executed_events(auto_user_updates, extinct_fid_set);

        for alert in alerts {
            self.dispatch_core_attacked_live_alert_with_reservation(
                std::slice::from_ref(&alert.group), alert.reservation, &alert.attacker_name,
            );
        }


    }

    /// フォールバック滅亡クリア・差分統合・DB永続化/タイムラプス用チャンクバイト列抽出を行う
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_tick_payloads(
        &self,
        board_width: usize,
        board_height: usize,
        mut final_cells: Vec<crate::board::Cell>,
        mut final_painters: Vec<u32>,
        mut final_development: Vec<u8>,
        auto_painter_dirty_cids: Vec<usize>,
        auto_dev_dirty_cids: Vec<usize>,
        auto_changed_cells: Vec<(u16, u16, crate::board::Cell)>,
        fallback_extinct_fids: Vec<u16>,
        report_changed_cells: &mut Vec<(u16, u16, crate::board::Cell)>,
    ) -> Result<PreparedTickPayloads, String> {
        let mut painter_dirty_set: std::collections::BTreeSet<usize> =
            auto_painter_dirty_cids.into_iter().collect();
        let mut dev_dirty_set: std::collections::BTreeSet<usize> =
            auto_dev_dirty_cids.into_iter().collect();
        let mut fallback_cleared: Vec<(u16, u16, crate::board::Cell)> = Vec::new();
        if !fallback_extinct_fids.is_empty() {
            let (cells_out, painters_out, dev_out, cleared, dirty_cids, dev_dirty_cids) =
                tokio::task::spawn_blocking(move || {
                    let mut tmp_board = Board::for_simulation_with_development(
                        board_width,
                        board_height,
                        final_cells,
                        final_painters,
                        final_development,
                        HashMap::new(),
                    );
                    let fids_set: HashSet<u16> = fallback_extinct_fids.into_iter().collect();
                    let cleared = tmp_board.clear_factions_cells_in_place(&fids_set);
                    let dirty_cids = tmp_board.take_painter_dirty_chunks();
                    let dev_dirty_cids = tmp_board.take_development_dirty_chunks();
                    (
                        tmp_board.cells,
                        tmp_board.cell_painters,
                        tmp_board.cell_development,
                        cleared,
                        dirty_cids,
                        dev_dirty_cids,
                    )
                })
                .await
                .map_err(|e| format!("フォールバック滅亡クリアタスク失敗: {}", e))?;
            final_cells = cells_out;
            final_painters = painters_out;
            final_development = dev_out;
            fallback_cleared = cleared;
            for cid in dirty_cids {
                painter_dirty_set.insert(cid);
            }
            for cid in dev_dirty_cids {
                dev_dirty_set.insert(cid);
            }
        }

        // 盤面ティック差分 → 自動塗り差分 → フォールバック滅亡クリアの順で統合し、同一 TX で保存するチャンクBLOBを事前に生成する
        let mut changed_cells = std::mem::take(report_changed_cells);
        let dirty_ids = {
            let board = self.board.read();
            painter_dirty_set.extend(board.painter_dirty_chunk_ids());
            dev_dirty_set.extend(board.development_dirty_chunk_ids());
            board.dirty_chunk_ids()
        };
        let cache_ver = self.snapshot_version.load(Ordering::Acquire);
        let cache_gen = self.map_generation.load(Ordering::Acquire);
        let cache_epoch = self.snapshot_cache_epoch.load(Ordering::Acquire);
        let reusable_gz = self
            .snapshot_cache
            .read()
            .as_ref()
            .filter(|c| {
                c.version == cache_ver
                    && c.map_generation == cache_gen
                    && c.cache_epoch == cache_epoch
                    && c.board_width == board_width
                    && c.board_height == board_height
            })
            .map(|c| c.gz_bytes.clone());
        let previous = Arc::clone(&self.board);
        let (final_cells, final_painters, final_development, chunk_payloads, painter_chunk_payloads, dev_chunk_payloads, mut tl_snapshot_gz,
            reused_cache_gz, changed_cells, index_chunk_ids, saved_chunk_ids, saved_painter_chunk_ids, saved_dev_chunk_ids) =
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                if !auto_changed_cells.is_empty() || !fallback_cleared.is_empty() {
                    let existing = std::mem::take(&mut changed_cells);
                    let mut dedup: HashMap<(u16, u16), crate::board::Cell> = HashMap::with_capacity(
                        existing.len() + auto_changed_cells.len() + fallback_cleared.len(),
                    );
                    for (x, y, cell) in existing {
                        dedup.insert((x, y), cell);
                    }
                    for (x, y, cell) in auto_changed_cells {
                        dedup.insert((x, y), cell);
                    }
                    for (x, y, cell) in fallback_cleared {
                        dedup.insert((x, y), cell);
                    }
                    changed_cells = dedup
                        .into_iter()
                        .map(|((x, y), cell)| (x, y, cell))
                        .collect();
                }
                let chunks_x = board_width / CHUNK_SIZE;
                let mut changed_cids_set = std::collections::BTreeSet::new();
                let mut index_cids = std::collections::BTreeSet::new();
                let original = previous.read();
                for &(x, y, next) in changed_cells.iter() {
                    let ux = x as usize;
                    let uy = y as usize;
                    if ux < board_width && uy < board_height {
                        let cid = (uy / CHUNK_SIZE) * chunks_x + (ux / CHUNK_SIZE);
                        changed_cids_set.insert(cid);
                        let old = original.cells[uy * board_width + ux];
                        if old.is_land() != next.is_land() || old.faction_id != next.faction_id
                            || old.is_core() != next.is_core()
                        {
                            index_cids.insert(cid);
                        }
                    }
                }
                drop(original);
                let index_chunk_ids: Vec<usize> = index_cids.into_iter().collect();
                changed_cids_set.extend(dirty_ids);
                let saved_chunk_ids: Vec<usize> = changed_cids_set.into_iter().collect();
                let saved_painter_chunk_ids: Vec<usize> = painter_dirty_set.into_iter().collect();
                let saved_dev_chunk_ids: Vec<usize> = dev_dirty_set.into_iter().collect();
                let encoded = encode_tick(
                    board_width,
                    board_height,
                    &final_cells,
                    &final_painters,
                    &final_development,
                    (&saved_chunk_ids, &saved_painter_chunk_ids, &saved_dev_chunk_ids),
                    reusable_gz.as_deref().filter(|_| changed_cells.is_empty()),
                )?;
                Ok((
                    final_cells,
                    final_painters,
                    final_development,
                    encoded.chunk_payloads,
                    encoded.painter_chunk_payloads,
                    encoded.dev_chunk_payloads,
                    encoded.tl_snapshot_gz,
                    encoded.mode == SnapshotMode::Cached,
                    changed_cells, index_chunk_ids, saved_chunk_ids, saved_painter_chunk_ids, saved_dev_chunk_ids,
                ))
            })
            .await
            .map_err(|e| format!("チャンクバイト列抽出タスク失敗: {}", e))??;

        // 再利用判定後に版・世代・キャッシュ世代が変化していた場合のみ圧縮し直す
        if reused_cache_gz
            && (self.snapshot_version.load(Ordering::Acquire) != cache_ver
                || self.map_generation.load(Ordering::Acquire) != cache_gen
                || self.snapshot_cache_epoch.load(Ordering::Acquire) != cache_epoch)
        {
            let cells_for_gz = final_cells.clone();
            tl_snapshot_gz = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let raw = Board::cells_to_bytes_le(&cells_for_gz);
                crate::timelapse::compress_gzip_fast(&raw)
            })
            .await
            .map_err(|e| format!("タイムラプス再圧縮タスク失敗: {}", e))??;
        }

        *report_changed_cells = changed_cells;
        Ok(PreparedTickPayloads {
            final_cells,
            final_painters,
            final_development,
            index_chunk_ids,
            saved_chunk_ids,
            saved_painter_chunk_ids,
            saved_dev_chunk_ids,
            chunk_payloads,
            painter_chunk_payloads,
            dev_chunk_payloads,
            tl_snapshot_gz,
        })
    }
}

#[test]
fn collected_chunks_keep_sparse_ids_and_payloads_in_order() {
    let ids: Vec<_> = (0..100).step_by(2).collect();
    let expected: Vec<_> = ids.iter().map(|&id| (id, vec![id as u8])).collect();
    for threads in [1, 4] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let actual = pool.install(|| collect_chunks(&ids, |id| vec![id as u8]));
        assert_eq!(actual, expected);
    }
}

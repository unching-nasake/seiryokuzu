use crate::board::ActionKind;
use crate::db::{
    insert_player_log, serialize_highlight_cells, NewUserNotification, PlayerLogInput,
    MAX_LOG_HIGHLIGHT_CELLS,
};
use crate::state::AppState;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// バッチ行動ログ1件に蓄積する最大座標数（超過時は自動フラッシュしてメモリ上限を保証）
pub(super) const MAX_BATCH_LOG_CELLS: usize = 200;
/// バッチ行動ログを自動フラッシュする無操作タイムアウト
pub(super) const BATCH_FLUSH_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// バッチ行動ログ開始からの最大経過時間（低速連打による侵略通知・ログ無限遅延を防止）
pub(super) const BATCH_FLUSH_MAX_AGE: Duration = Duration::from_secs(20);
pub(crate) const PENDING_BATCH_LOG_PREFIX: &str = "pending_batch_log:";

static PENDING_BATCH_LOG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// サーバー側で一括塗りの集約区間ごとに固有IDを発行する（別タブ・別集約区間の混在防止）
pub(super) fn next_batch_segment_id() -> String {
    let seq = PENDING_BATCH_LOG_SEQ.fetch_add(1, Ordering::Relaxed);
    let now_nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
    format!("seg_{now_nanos:020}_{seq:016x}")
}

/// 複数選択バッチ中にトランザクション外へ退避した領土操作ログ1件分の情報
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct DeferredTerritoryLog {
    #[serde(default)]
    pub(super) actor_faction_id: Option<u16>,
    #[serde(default)]
    pub(super) batch_id: u32,
    #[serde(default)]
    pub(super) segment_id: String,
    pub(super) season_id: i64,
    pub(super) map_generation: u64,
    pub(super) user_id: i64,
    pub(super) username: String,
    pub(super) faction_id: i64,
    pub(super) faction_name: String,
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) kind: ActionKind,
    pub(super) cost: u32,
    pub(super) target_faction_id: i64,
    pub(super) target_faction_name: Option<String>,
    pub(super) defender_extinct: bool,
    #[serde(default)]
    pub(super) defender_recipients: Vec<i64>,
    pub(super) single_summary: String,
    #[serde(skip)]
    pub(super) pending_key: Option<String>,
}

/// 一括塗りの集約前レコードを盤面更新と同一の SQLite トランザクションへ永続化する
pub(super) async fn persist_pending_batch_log_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    log: &DeferredTerritoryLog,
) -> Result<String, sqlx::Error> {
    let seq = PENDING_BATCH_LOG_SEQ.fetch_add(1, Ordering::Relaxed);
    let now_nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
    let key = format!("{PENDING_BATCH_LOG_PREFIX}{now_nanos:020}_{seq:016x}");
    let json = serde_json::to_string(log)
        .map_err(|e| sqlx::Error::Protocol(format!("一括塗り集約前ログのシリアライズ失敗: {e}")))?;
    crate::db::save_setting_in_tx(tx, &key, &json).await?;
    Ok(key)
}

#[derive(Clone, Debug, Default)]
pub(super) struct EnemyCaptureStat {
    name: String,
    normal: u32,
    core: u32,
}

/// WebSocket 接続内で進行中の複数選択塗りバッチ集計状態
#[derive(Debug)]
pub(super) struct ActivePaintBatch {
    pub(super) actor_faction_id: Option<u16>,
    pub(super) batch_id: u32,
    pub(super) segment_id: String,
    pub(super) season_id: i64,
    pub(super) map_generation: u64,
    pub(super) user_id: i64,
    pub(super) username: String,
    pub(super) faction_id: i64,
    pub(super) faction_name: String,
    total_actions: u32,
    claim_count: u32,
    reinforce_count: u32,
    capture_normal_count: u32,
    capture_core_count: u32,
    total_ap: u32,
    enemy_captures: BTreeMap<i64, EnemyCaptureStat>,
    pub(super) captured_enemy_cells: BTreeMap<u16, Vec<[u16; 2]>>,
    captured_enemy_cell_sets: BTreeMap<u16, HashSet<[u16; 2]>>,
    /// 防衛勢力ID -> (確定時受信者ID -> (座標一覧, 奪取件数))
    captured_enemy_recipient_captures: BTreeMap<u16, BTreeMap<i64, (Vec<[u16; 2]>, usize)>>,
    captured_enemy_recipient_cell_sets: BTreeMap<u16, BTreeMap<i64, HashSet<[u16; 2]>>>,
    extinct_defenders: HashSet<u16>,
    pub(super) cells: Vec<[u16; 2]>,
    cell_set: HashSet<(u16, u16)>,
    single_fallback: Option<(String, i64)>,
    pending_keys: Vec<String>,
    pub(super) started_at: tokio::time::Instant,
    pub(super) last_updated_at: tokio::time::Instant,
}

impl ActivePaintBatch {
    pub(super) fn from_first(batch_id: u32, log: DeferredTerritoryLog) -> Self {
        let now = tokio::time::Instant::now();
        let mut batch = Self {
            actor_faction_id: log.actor_faction_id,
            batch_id,
            segment_id: if log.segment_id.is_empty() {
                next_batch_segment_id()
            } else {
                log.segment_id.clone()
            },
            season_id: log.season_id,
            map_generation: log.map_generation,
            user_id: log.user_id,
            username: log.username.clone(),
            faction_id: log.faction_id,
            faction_name: log.faction_name.clone(),
            total_actions: 0,
            claim_count: 0,
            reinforce_count: 0,
            capture_normal_count: 0,
            capture_core_count: 0,
            total_ap: 0,
            enemy_captures: BTreeMap::new(),
            captured_enemy_cells: BTreeMap::new(),
            captured_enemy_cell_sets: BTreeMap::new(),
            captured_enemy_recipient_captures: BTreeMap::new(),
            captured_enemy_recipient_cell_sets: BTreeMap::new(),
            extinct_defenders: HashSet::new(),
            cells: Vec::new(),
            cell_set: HashSet::new(),
            single_fallback: None,
            pending_keys: Vec::new(),
            started_at: now,
            last_updated_at: now,
        };
        batch.push(log);
        batch
    }

    pub(super) fn flush_deadline(&self) -> tokio::time::Instant {
        (self.last_updated_at + BATCH_FLUSH_IDLE_TIMEOUT).min(self.started_at + BATCH_FLUSH_MAX_AGE)
    }

    pub(super) fn is_max_age_reached(&self) -> bool {
        self.started_at.elapsed() >= BATCH_FLUSH_MAX_AGE
    }

    pub(super) fn matches_context(&self, batch_id: u32, log: &DeferredTerritoryLog) -> bool {
        self.batch_id == batch_id
            && self.season_id == log.season_id
            && self.map_generation == log.map_generation
            && self.user_id == log.user_id
            && self.actor_faction_id == log.actor_faction_id
            && self.faction_id == log.faction_id
    }

    /// バッチ内の敵領土・敵中核奪取統計および侵略通知対象座標・確定時受信者IDを記録する
    fn record_enemy_capture(
        &mut self,
        target_faction_id: i64,
        target_faction_name: Option<String>,
        x: u16,
        y: u16,
        is_core: bool,
        defender_recipients: Vec<i64>,
    ) {
        if target_faction_id <= 0 {
            return;
        }
        let name = target_faction_name.unwrap_or_else(|| format!("勢力#{}", target_faction_id));
        let entry = self.enemy_captures.entry(target_faction_id).or_default();
        if entry.name.is_empty() {
            entry.name = name;
        }
        if is_core {
            entry.core += 1;
        } else {
            entry.normal += 1;
        }
        if let Ok(def_fid) = u16::try_from(target_faction_id) {
            if !self.extinct_defenders.contains(&def_fid) {
                let coords = self.captured_enemy_cells.entry(def_fid).or_default();
                let coord_set = self.captured_enemy_cell_sets.entry(def_fid).or_default();
                if coords.len() < MAX_LOG_HIGHLIGHT_CELLS && coord_set.insert([x, y]) {
                    coords.push([x, y]);
                }
                if !defender_recipients.is_empty() {
                    let per_uid = self
                        .captured_enemy_recipient_captures
                        .entry(def_fid)
                        .or_default();
                    let per_uid_sets = self
                        .captured_enemy_recipient_cell_sets
                        .entry(def_fid)
                        .or_default();
                    for uid in defender_recipients {
                        let (uid_cells, uid_count) = per_uid.entry(uid).or_default();
                        *uid_count += 1;
                        let uid_set = per_uid_sets.entry(uid).or_default();
                        if uid_cells.len() < MAX_LOG_HIGHLIGHT_CELLS && uid_set.insert([x, y]) {
                            uid_cells.push([x, y]);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn push(&mut self, log: DeferredTerritoryLog) {
        if self.total_actions == 0 {
            self.single_fallback = Some((log.single_summary.clone(), log.target_faction_id));
        }
        self.total_actions += 1;
        self.total_ap += log.cost;
        if self.cell_set.insert((log.x, log.y)) {
            self.cells.push([log.x, log.y]);
        }
        if let Some(key) = log.pending_key {
            self.pending_keys.push(key);
        }
        if log.defender_extinct && log.target_faction_id > 0 {
            if let Ok(def_fid) = u16::try_from(log.target_faction_id) {
                self.extinct_defenders.insert(def_fid);
                self.captured_enemy_cells.remove(&def_fid);
                self.captured_enemy_cell_sets.remove(&def_fid);
                self.captured_enemy_recipient_captures.remove(&def_fid);
                self.captured_enemy_recipient_cell_sets.remove(&def_fid);
            }
        }
        match log.kind {
            ActionKind::ClaimNeutral => self.claim_count += 1,
            ActionKind::Reinforce => self.reinforce_count += 1,
            ActionKind::CaptureEnemyNormal => {
                self.capture_normal_count += 1;
                self.record_enemy_capture(
                    log.target_faction_id,
                    log.target_faction_name,
                    log.x,
                    log.y,
                    false,
                    log.defender_recipients,
                );
            }
            ActionKind::CaptureEnemyCore => {
                self.capture_core_count += 1;
                self.record_enemy_capture(
                    log.target_faction_id,
                    log.target_faction_name,
                    log.x,
                    log.y,
                    true,
                    log.defender_recipients,
                );
            }
            ActionKind::Recolor | ActionKind::Develop => {}
        }
        self.last_updated_at = tokio::time::Instant::now();
    }

    /// 蓄積したバッチ内容から行動ログレコード `(summary, target_faction_id, highlight_cells_json)` を構築する
    fn build_log_record(&self) -> Option<(String, i64, Option<String>)> {
        if self.total_actions == 0 {
            return None;
        }
        if self.total_actions == 1 {
            return self
                .single_fallback
                .as_ref()
                .map(|(summary, target_fid)| (summary.clone(), *target_fid, None));
        }

        let unique_cells = self.cells.len();
        let capture_total = self.capture_normal_count + self.capture_core_count;
        let mut notes: Vec<String> = Vec::new();
        let base = if self.claim_count == self.total_actions {
            format!("{}マス塗り", unique_cells)
        } else if self.reinforce_count == self.total_actions {
            if unique_cells as u32 == self.total_actions {
                format!("{}マス重ね塗り", unique_cells)
            } else {
                format!(
                    "{}マス重ね塗り 計{}回",
                    unique_cells, self.total_actions
                )
            }
        } else if capture_total == self.total_actions && self.enemy_captures.len() == 1 {
            let stat = self.enemy_captures.values().next().unwrap();
            if stat.normal == 0 {
                format!("「{}」中核 {}マス奪取", stat.name, stat.core)
            } else if stat.core == 0 {
                format!("「{}」領土 {}マス奪取", stat.name, stat.normal)
            } else {
                notes.push(format!("中核{}", stat.core));
                format!("「{}」{}マス奪取", stat.name, capture_total)
            }
        } else if capture_total == self.total_actions && self.enemy_captures.len() > 1 {
            let parts: Vec<String> = self
                .enemy_captures
                .values()
                .map(|stat| {
                    let total = stat.normal + stat.core;
                    if stat.core > 0 && stat.normal > 0 {
                        format!("「{}」{}マス（中核{}）", stat.name, total, stat.core)
                    } else if stat.core > 0 {
                        format!("「{}」中核{}マス", stat.name, stat.core)
                    } else {
                        format!("「{}」{}マス", stat.name, total)
                    }
                })
                .collect();
            notes.push(parts.join("・"));
            format!("計{}マス奪取", capture_total)
        } else {
            if self.enemy_captures.len() == 1 {
                let stat = self.enemy_captures.values().next().unwrap();
                let total = stat.normal + stat.core;
                if stat.normal == 0 {
                    notes.push(format!("「{}」中核{}マス奪取", stat.name, stat.core));
                } else if stat.core > 0 {
                    notes.push(format!(
                        "「{}」{}マス奪取（中核{}）",
                        stat.name, total, stat.core
                    ));
                } else {
                    notes.push(format!("「{}」{}マス奪取", stat.name, total));
                }
            } else if self.enemy_captures.len() > 1 {
                let parts: Vec<String> = self
                    .enemy_captures
                    .values()
                    .map(|stat| format!("「{}」{}マス奪取", stat.name, stat.normal + stat.core))
                    .collect();
                notes.push(parts.join("・"));
            }
            if self.reinforce_count > 0 {
                notes.push(format!("重ね塗り{}回", self.reinforce_count));
            }
            format!("{}マス塗り", unique_cells)
        };

        let summary = if notes.is_empty() {
            format!("{} (-{} AP)", base, self.total_ap)
        } else {
            format!("{}（{} / -{} AP）", base, notes.join("・"), self.total_ap)
        };

        let target_fid = self
            .enemy_captures
            .iter()
            .max_by(|(fid_a, stat_a), (fid_b, stat_b)| {
                let cnt_a = stat_a.normal + stat_a.core;
                let cnt_b = stat_b.normal + stat_b.core;
                cnt_a.cmp(&cnt_b).then_with(|| fid_b.cmp(fid_a))
            })
            .map(|(&fid, _)| fid)
            .unwrap_or(0);

        let highlight_cells = serialize_highlight_cells(&self.cells);
        Some((summary, target_fid, highlight_cells))
    }

    /// 滅亡した防衛勢力を除き、確定時点の宛先別（座標一覧・奪取件数一致）に侵略通知グループを集約する
    fn build_core_attack_recipient_groups(
        &self,
    ) -> Vec<(u16, Vec<(Vec<i64>, Vec<[u16; 2]>, usize)>)> {
        let mut result = Vec::new();
        for (defender_fid, cells) in &self.captured_enemy_cells {
            if cells.is_empty() {
                continue;
            }
            let Some(per_uid) = self.captured_enemy_recipient_captures.get(defender_fid) else {
                continue;
            };
            if per_uid.is_empty() {
                continue;
            }
            let allowed_cells: HashSet<[u16; 2]> = cells.iter().copied().collect();
            let mut grouped: BTreeMap<(Vec<[u16; 2]>, usize), Vec<i64>> = BTreeMap::new();
            for (&uid, (uid_cells, uid_count)) in per_uid {
                let filtered_cells: Vec<[u16; 2]> = uid_cells
                    .iter()
                    .copied()
                    .filter(|c| allowed_cells.contains(c))
                    .collect();
                if filtered_cells.is_empty() {
                    continue;
                }
                grouped
                    .entry((filtered_cells, *uid_count))
                    .or_default()
                    .push(uid);
            }
            if grouped.is_empty() {
                continue;
            }
            let groups: Vec<(Vec<i64>, Vec<[u16; 2]>, usize)> = grouped
                .into_iter()
                .map(|((g_cells, g_count), g_uids)| (g_uids, g_cells, g_count))
                .collect();
            result.push((*defender_fid, groups));
        }
        result
    }
}

/// 宛先別侵略通知グループから DB 永続化用の通知レコードを構築する
pub(crate) fn build_core_attack_notifications_for_groups(
    attacker_name: &str,
    groups: &[(Vec<i64>, Vec<[u16; 2]>, usize)],
) -> Vec<NewUserNotification> {
    let mut notifs = Vec::new();
    for (recipients, cells, total_captured_count) in groups {
        if recipients.is_empty() || cells.is_empty() {
            continue;
        }
        let mut seen = HashSet::with_capacity(cells.len().min(MAX_LOG_HIGHLIGHT_CELLS));
        let mut deduped = Vec::with_capacity(cells.len().min(MAX_LOG_HIGHLIGHT_CELLS));
        for &[x, y] in cells {
            if deduped.len() >= MAX_LOG_HIGHLIGHT_CELLS {
                break;
            }
            if seen.insert((x, y)) {
                deduped.push([x, y]);
            }
        }
        if deduped.is_empty() {
            continue;
        }
        let effective_count = (*total_captured_count).max(deduped.len());
        let alert_msg = AppState::format_core_attacked_message(attacker_name, effective_count);
        let hl_json = serialize_highlight_cells(&deduped);
        notifs.extend(AppState::build_bulk_user_notifications_with_cells(
            recipients,
            "war",
            "侵略された！",
            &alert_msg,
            None,
            None,
            None,
            hl_json.as_deref(),
        ));
    }
    notifs
}

/// 終了区間のキー消費と履歴保存を同一 TX で行う。再試行ではライブ通知を扱わない。
async fn save_batch_history(
    pool: &sqlx::SqlitePool,
    batch: &ActivePaintBatch,
    pending_notifs: &[NewUserNotification],
) -> Result<bool, sqlx::Error> {
    let Some((summary, target_fid, highlight_cells)) = batch.build_log_record() else {
        return Ok(false);
    };
    let category = if batch.capture_normal_count + batch.capture_core_count > 0 {
        "war"
    } else {
        "territory"
    };
    let mut tx = crate::db::begin_immediate(pool).await?;
    if !batch.pending_keys.is_empty() {
        let mut deleted = 0u64;
        for chunk in batch.pending_keys.chunks(200) {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "DELETE FROM game_settings WHERE key IN (",
            );
            let mut sep = qb.separated(", ");
            for key in chunk {
                sep.push_bind(key);
            }
            sep.push_unseparated(")");
            deleted += qb.build().execute(&mut *tx).await?.rows_affected();
        }
        if deleted == 0 {
            // 再試行や起動時リカバリで既に公開済みなら重複挿入しない
            tx.commit().await?;
            return Ok(false);
        }
    }
    insert_player_log(
        &mut *tx,
        PlayerLogInput::new(
            batch.season_id,
            batch.user_id,
            &batch.username,
            batch.faction_id,
            category,
            &summary,
        )
        .with_target(target_fid)
        .with_cells(highlight_cells.as_deref()),
    )
    .await?;
    if !pending_notifs.is_empty() {
        crate::db::insert_user_notifications_in_tx(&mut tx, batch.season_id, pending_notifs)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// 蓄積中の複数選択バッチログを DB へ 1 行記録し、ログ更新イベントを配信する
pub(super) async fn flush_active_batch(state: &AppState, active_batch: &mut Option<ActivePaintBatch>) {
    let Some(batch) = active_batch.take() else {
        return;
    };
    let mut lifecycle_guard = state.season_lifecycle_lock.read().await;
    if state.current_season_id() != batch.season_id
        || state.map_generation.load(Ordering::Acquire) != batch.map_generation
    {
        return;
    }
    let attacker_fid = u16::try_from(batch.faction_id).ok().filter(|&fid| fid > 0);
    let mut pending_notifs: Vec<NewUserNotification> = Vec::new();
    let mut batch_notify_targets: Vec<(
        crate::state::CoreAttackBatchNotifyReservation,
        Vec<(Vec<i64>, Vec<[u16; 2]>, usize)>,
    )> = Vec::new();
    if let Some(att_fid) = attacker_fid {
        for (defender_fid, groups) in batch.build_core_attack_recipient_groups() {
            // 同一攻守ペアの DB 履歴枠とライブ通知枠を同じイベントへ同時にひも付ける
            if let Some(res) = state.reserve_core_attack_batch_notify(defender_fid, att_fid) {
                pending_notifs.extend(build_core_attack_notifications_for_groups(
                    &batch.faction_name,
                    &groups,
                ));
                batch_notify_targets.push((res, groups));
            }
        }
    }

    let mut log_saved = false;
    let mut already_published = false;
    let mut last_err = None;
    for attempt in 0..3 {
        let save_res = save_batch_history(&state.pool, &batch, &pending_notifs).await;
        match save_res {
            Ok(true) => {
                log_saved = true;
                break;
            }
            Ok(false) => {
                already_published = true;
                break;
            }
            Err(e) => {
                last_err = Some(e);
                if attempt < 2 {
                    // 同時に失敗した接続の書き込みが再び集中しないよう待機時間をずらす。
                    let delay = (100_u64 << attempt) + rand::random::<u64>() % 50;
                    drop(lifecycle_guard);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    lifecycle_guard = state.season_lifecycle_lock.read().await;
                    if state.current_season_id() != batch.season_id
                        || state.map_generation.load(Ordering::Acquire) != batch.map_generation
                    {
                        for (res, _) in batch_notify_targets {
                            state.rollback_core_attack_batch_notify_all(res);
                        }
                        return;
                    }
                }
            }
        }
    }
    if already_published {
        for (res, _) in batch_notify_targets {
            state.rollback_core_attack_batch_notify_all(res);
        }
        return;
    }
    if !log_saved {
        // 永続キーがある場合は同じ予約・宛先で履歴だけを再試行する。
        if batch.pending_keys.is_empty() {
            for (res, _) in &batch_notify_targets {
                state.rollback_core_attack_batch_db_only(res);
            }
        }
        if let Some(e) = last_err {
            // ログ保存が一時エラーで失敗しても、防衛側へのライブ侵略通知は落とさず継続実行する
            tracing::error!("複数選択行動ログ保存に失敗しました（侵略通知は継続）: {}", e);
        }
    }
    // 世代照合済みの読み取りガードは WS・Push のキュー投入完了まで保持し、
    // マップ再生成・シーズン切替直後に旧通知が新世代名義で投入されるのを防ぐ（外部配信完了は待たない）。
    for (res, groups) in batch_notify_targets {
        state.dispatch_core_attacked_live_alert_with_reservation(
            &groups,
            res,
            &batch.faction_name,
        );
    }
    drop(lifecycle_guard);
    if !log_saved && !batch.pending_keys.is_empty() {
        // 枠が埋まった場合は接続側に待機させ、無制限にタスクを生成しない。
        let Ok(slot) = state.batch_log_retry_slots.clone().acquire_owned().await else {
            return;
        };
        let pool = state.pool.clone();
        let lifecycle = state.season_lifecycle_lock.clone();
        let season = state.season_id.clone();
        let generation = state.map_generation.clone();
        let mut shutdown = state.shutdown_tx.subscribe();
        tokio::spawn(async move {
            let _slot = slot;
            let mut delay = 1;
            while !*shutdown.borrow() && !pool.is_closed() {
                let jitter = rand::random::<u64>() % 250;
                tokio::select! {
                    _ = shutdown.changed() => return,
                    _ = tokio::time::sleep(Duration::from_millis(delay * 1000 + jitter)) => {}
                }
                let _guard = lifecycle.read().await;
                if season.load(Ordering::Acquire) != batch.season_id
                    || generation.load(Ordering::Acquire) != batch.map_generation
                {
                    return;
                }
                match save_batch_history(&pool, &batch, &pending_notifs).await {
                    Ok(_) => return,
                    Err(e) => {
                        delay = (delay * 2).min(60);
                        tracing::warn!(delay, "一括塗り履歴の再試行に失敗: {}", e);
                    }
                }
            }
        });
    }
}

/// `pending_batch_log:<nanos>_<seq>` 形式のキーから元の記録時刻（Unix ナノ秒）を取り出す
fn parse_pending_batch_log_timestamp_nanos(key: &str) -> Option<u64> {
    let rest = key.strip_prefix(PENDING_BATCH_LOG_PREFIX)?;
    let (ts_part, _) = rest.split_once('_')?;
    ts_part.parse::<u64>().ok()
}

/// 既存トランザクション内で対象シーズンの未公開一括塗りログを一度だけ集約公開し、一時キーを削除する
pub(crate) async fn recover_pending_batch_logs_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    target_season_id: i64,
) -> Result<usize, String> {
    let like_pattern = format!("{PENDING_BATCH_LOG_PREFIX}%");
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM game_settings WHERE key LIKE ? ORDER BY key ASC",
    )
    .bind(&like_pattern)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| format!("未公開一括塗りログの読み込み失敗: {e}"))?;
    if rows.is_empty() {
        return Ok(0);
    }

    let mut all_keys: Vec<String> = Vec::with_capacity(rows.len());
    // (season_id, map_generation, user_id, faction_id, segment_id) ごとに集約する（別タブ・別集約区間を分離）
    let mut batches: Vec<(ActivePaintBatch, Option<u64>)> = Vec::new();
    let mut index_by_group: std::collections::HashMap<(i64, u64, i64, i64, String), usize> =
        std::collections::HashMap::new();

    for (key, value) in rows {
        all_keys.push(key.clone());
        let recorded_nanos = parse_pending_batch_log_timestamp_nanos(&key);
        let mut log: DeferredTerritoryLog = match serde_json::from_str(&value) {
            Ok(parsed) => parsed,
            Err(e) => {
                tracing::warn!(key = %key, "破損した未公開一括塗りログを破棄します: {}", e);
                continue;
            }
        };
        if log.season_id != target_season_id {
            continue;
        }
        log.pending_key = Some(key);
        let segment_key = if log.segment_id.is_empty() {
            format!("legacy:{}", log.batch_id)
        } else {
            log.segment_id.clone()
        };
        let group_key = (
            log.season_id,
            log.map_generation,
            log.user_id,
            log.faction_id,
            segment_key,
        );
        if let Some(&idx) = index_by_group.get(&group_key) {
            batches[idx].0.push(log);
            if let Some(ts) = recorded_nanos {
                batches[idx].1 = Some(batches[idx].1.map_or(ts, |prev| prev.max(ts)));
            }
        } else {
            let idx = batches.len();
            let batch_id = log.batch_id;
            batches.push((ActivePaintBatch::from_first(batch_id, log), recorded_nanos));
            index_by_group.insert(group_key, idx);
        }
    }

    let mut deleted = 0u64;
    for chunk in all_keys.chunks(200) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "DELETE FROM game_settings WHERE key IN (",
        );
        let mut sep = qb.separated(", ");
        for key in chunk {
            sep.push_bind(key);
        }
        sep.push_unseparated(")");
        deleted += qb
            .build()
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("未公開一括塗りログ削除失敗: {e}"))?
            .rows_affected();
    }
    let mut published = 0usize;
    if deleted > 0 {
        // 30秒枠の判定に使う区間の終了時刻順で履歴を復元する（同時刻は出現順、時刻不明は末尾）
        batches.sort_by(|(_, a_ts), (_, b_ts)| match (a_ts, b_ts) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        // 元の記録時刻に基づいて通常の30秒クールダウン枠を再構成し、各区間の確定宛先で履歴を復元する（古い外部Pushは再送しない）
        let cooldown_nanos =
            crate::state::CORE_ATTACK_ALERT_COOLDOWN_SECS.saturating_mul(1_000_000_000);
        let mut last_notified_by_pair: std::collections::HashMap<(u16, u16), Option<u64>> =
            std::collections::HashMap::new();
        for (batch, batch_ts_nanos) in &batches {
            let Some((summary, target_fid, highlight_cells)) = batch.build_log_record() else {
                continue;
            };
            let category = if batch.capture_normal_count + batch.capture_core_count > 0 {
                "war"
            } else {
                "territory"
            };
            insert_player_log(
                &mut **tx,
                PlayerLogInput::new(
                    batch.season_id,
                    batch.user_id,
                    &batch.username,
                    batch.faction_id,
                    category,
                    &summary,
                )
                .with_target(target_fid)
                .with_cells(highlight_cells.as_deref()),
            )
            .await
            .map_err(|e| format!("未公開一括塗りログ復元公開失敗: {e}"))?;
            if let Ok(attacker_fid) = u16::try_from(batch.faction_id) {
                if attacker_fid > 0 {
                    let mut recovered_notifs: Vec<NewUserNotification> = Vec::new();
                    for (defender_fid, groups) in batch.build_core_attack_recipient_groups() {
                        let pair = (defender_fid, attacker_fid);
                        let should_notify = match last_notified_by_pair.get(&pair) {
                            None => true,
                            Some(Some(prev_ts)) => batch_ts_nanos
                                .is_some_and(|cur_ts| cur_ts.saturating_sub(*prev_ts) >= cooldown_nanos),
                            Some(None) => false,
                        };
                        if should_notify {
                            last_notified_by_pair.insert(pair, *batch_ts_nanos);
                            recovered_notifs.extend(build_core_attack_notifications_for_groups(
                                &batch.faction_name,
                                &groups,
                            ));
                        }
                    }
                    if !recovered_notifs.is_empty() {
                        crate::db::insert_user_notifications_in_tx(
                            tx,
                            batch.season_id,
                            &recovered_notifs,
                        )
                        .await
                        .map_err(|e| format!("未公開一括侵略通知履歴の復元保存失敗: {e}"))?;
                    }
                }
            }
            published += 1;
        }
    }
    Ok(published)
}

/// 起動時に未公開の一括塗り集約前ログを復元し、同一トランザクションで重複なく公開する
pub(crate) async fn recover_pending_batch_logs_on_startup(
    pool: &sqlx::SqlitePool,
    current_season_id: i64,
) -> Result<usize, String> {
    let mut tx = crate::db::begin_immediate(pool)
        .await
        .map_err(|e| format!("未公開一括塗りログ復元TX開始失敗: {e}"))?;
    let published = recover_pending_batch_logs_in_tx(&mut tx, current_season_id).await?;
    tx.commit()
        .await
        .map_err(|e| format!("未公開一括塗りログ復元TXコミット失敗: {e}"))?;
    Ok(published)
}

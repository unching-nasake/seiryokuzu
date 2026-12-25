use super::*;

#[derive(Serialize, sqlx::FromRow)]
struct TimelapseSeason {
    season_id: i64,
    season_number: i64,
    start_unix: i64,
    end_unix: i64,
    max_layers: u8,
    assimilation_required_ticks: u8,
}

impl TimelapseSeason {
    fn current(state: &AppState) -> Self {
        let rules = state.current_game_rules();
        let schedule = crate::season::SeasonSchedule::from_rules(rules);
        let cycle = state.current_cycle_id();
        Self {
            season_id: state.current_season_id(),
            season_number: cycle,
            start_unix: crate::season::cycle_start_utc(cycle, schedule).timestamp(),
            end_unix: crate::season::cycle_end_utc(cycle, schedule).timestamp(),
            max_layers: rules.max_layers,
            assimilation_required_ticks: rules.assimilation_required_ticks,
        }
    }
}

pub async fn list_timelapse_seasons(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _guard = state.season_lifecycle_lock.read().await;
    let mut seasons = vec![TimelapseSeason::current(&state)];
    match sqlx::query_as::<_, TimelapseSeason>(
        "SELECT * FROM timelapse_archives WHERE retained = 1 ORDER BY season_id DESC"
    ).fetch_all(&state.pool).await {
        Ok(archives) => seasons.extend(archives),
        Err(e) => return api_internal_err("アーカイブ一覧取得失敗", e),
    }
    Json(serde_json::json!({ "seasons": seasons })).into_response()
}

#[derive(Serialize, sqlx::FromRow)]
pub struct TimelapseFrameMeta {
    pub id: i64,
    pub tick_number: i64,
    pub board_width: i64,
    pub board_height: i64,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_layers: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assimilation_required_ticks: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct TimelapseFactionNameEntry {
    from_frame_id: i64,
    name: String,
}

#[derive(Serialize)]
pub(super) struct TimelapseFactionColorEntry {
    from_frame_id: i64,
    color_id: i64,
}

#[derive(Serialize)]
pub(super) struct TimelapseFactionMeta {
    id: i64,
    name: String,
    color_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    name_history: Option<Vec<TimelapseFactionNameEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_history: Option<Vec<TimelapseFactionColorEntry>>,
}

#[derive(Serialize)]
struct TimelapseBundleFrameMeta {
    id: i64,
    tick_number: i64,
    board_width: i64,
    board_height: i64,
    created_at: String,
    gz_len: u32,
    encoding: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    keyframe_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_layers: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    assimilation_required_ticks: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_event_id: Option<i64>,
}

#[derive(Serialize)]
struct TimelapseAllianceHistoryEntry {
    from_frame_id: i64,
    alliances: Vec<crate::state::TimelapseAllianceSnapshot>,
}

#[derive(Serialize)]
struct TimelapseBundleHeader {
    version: u8,
    season_id: i64,
    season_number: i64,
    exported_at: String,
    max_layers: u8,
    assimilation_required_ticks: u8,
    factions: Vec<TimelapseFactionMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alliance_history: Option<Vec<TimelapseAllianceHistoryEntry>>,
    frames: Vec<TimelapseBundleFrameMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diplomacy_snapshots: Option<Vec<crate::db::timelapse_diplomacy::TimelapseDiplomacySnapshotEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<crate::db::timelapse_diplomacy::TimelapseEvent>>,
}

async fn fetch_timelapse_alliance_history(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
) -> Result<Option<Vec<TimelapseAllianceHistoryEntry>>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT frame_id, alliances_json
        FROM timelapse_alliances
        WHERE season_id = ?
        ORDER BY frame_id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut entries = Vec::with_capacity(rows.len());
    for r in rows {
        let frame_id: i64 = r.get("frame_id");
        let raw_json: String = r.get("alliances_json");
        let alliances: Vec<crate::state::TimelapseAllianceSnapshot> =
            serde_json::from_str(&raw_json).unwrap_or_default();
        entries.push(TimelapseAllianceHistoryEntry {
            from_frame_id: frame_id,
            alliances,
        });
    }
    Ok(Some(entries))
}

/// シーズン内の滅亡勢力履歴と生存勢力をマージしてタイムラプス用勢力メタデータ一覧を返す
async fn fetch_timelapse_factions(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
) -> Result<Vec<TimelapseFactionMeta>, sqlx::Error> {
    let faction_rows = sqlx::query(
        r#"
        SELECT faction_id AS id, name, color_id, 0 AS is_live
        FROM faction_history
        WHERE season_id = ?
        UNION ALL
        SELECT id, name, color_id, 1 AS is_live
        FROM factions
        WHERE season_id = ?
        ORDER BY id ASC, is_live ASC
        "#,
    )
    .bind(season_id)
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;

    let name_history_rows = sqlx::query(
        r#"
        SELECT faction_id, frame_id, name
        FROM timelapse_faction_names
        WHERE season_id = ?
        ORDER BY faction_id ASC, frame_id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut history_by_faction: std::collections::HashMap<i64, Vec<TimelapseFactionNameEntry>> =
        std::collections::HashMap::new();
    for r in name_history_rows {
        let fid: i64 = r.get("faction_id");
        history_by_faction
            .entry(fid)
            .or_default()
            .push(TimelapseFactionNameEntry {
                from_frame_id: r.get("frame_id"),
                name: r.get("name"),
            });
    }

    let color_history_rows = sqlx::query(
        r#"
        SELECT faction_id, frame_id, color_id
        FROM timelapse_faction_colors
        WHERE season_id = ?
        ORDER BY faction_id ASC, frame_id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut color_history_by_faction: std::collections::HashMap<i64, Vec<TimelapseFactionColorEntry>> =
        std::collections::HashMap::new();
    for r in color_history_rows {
        let fid: i64 = r.get("faction_id");
        color_history_by_faction
            .entry(fid)
            .or_default()
            .push(TimelapseFactionColorEntry {
                from_frame_id: r.get("frame_id"),
                color_id: r.get("color_id"),
            });
    }

    let mut merged: std::collections::BTreeMap<i64, TimelapseFactionMeta> =
        std::collections::BTreeMap::new();
    for r in faction_rows {
        let id: i64 = r.get("id");
        let name: String = r.get("name");
        merged.insert(
            id,
            TimelapseFactionMeta {
                id,
                name,
                color_id: r.get("color_id"),
                name_history: None,
                color_history: None,
            },
        );
    }
    for (id, meta) in &mut merged {
        if let Some(entries) = history_by_faction.remove(id) {
            // 改名が一度も起きていない勢力（1件のみで現行名と一致）はペイロード削減のため省略する
            let unchanged = entries.len() == 1 && entries[0].name == meta.name;
            if !entries.is_empty() && !unchanged {
                meta.name_history = Some(entries);
            }
        }
        if let Some(entries) = color_history_by_faction.remove(id) {
            // 色変更が一度も起きていない勢力（1件のみで現行色と一致）はペイロード削減のため省略する
            let unchanged = entries.len() == 1 && entries[0].color_id == meta.color_id;
            if !entries.is_empty() && !unchanged {
                meta.color_history = Some(entries);
            }
        }
    }
    Ok(merged.into_values().collect())
}

#[derive(Default, Deserialize)]
pub struct TimelapseQuery {
    pub season_id: Option<i64>,
    pub v: Option<String>,
}

// フレーム・差分チェイン・勢力履歴をシーズン切替や分割削除と整合する同じ時点から読む。
async fn timelapse_snapshot(
    state: &AppState, query: TimelapseQuery,
) -> Result<(sqlx::Transaction<'static, sqlx::Sqlite>, TimelapseSeason), Response> {
    let _guard = state.season_lifecycle_lock.read().await;
    let current = TimelapseSeason::current(state);
    let sid = query.season_id.unwrap_or(current.season_id);
    if sid <= 0 {
        return Err(api_err(StatusCode::BAD_REQUEST, "シーズンIDが不正です"));
    }
    let mut tx = state.pool.begin().await
        .map_err(|e| api_internal_err("タイムラプス読み取り開始失敗", e))?;
    let archive = sqlx::query_as::<_, TimelapseSeason>(
        "SELECT * FROM timelapse_archives WHERE season_id = ? AND retained = 1"
    ).bind(sid).fetch_optional(&mut *tx).await
        .map_err(|e| api_internal_err("アーカイブ取得失敗", e))?;
    let season = if sid == current.season_id {
        current
    } else {
        archive.ok_or_else(|| api_err(StatusCode::NOT_FOUND, "保存されたシーズンが見つかりません"))?
    };
    Ok((tx, season))
}

pub async fn list_timelapse_frames(
    axum::extract::Query(query): axum::extract::Query<TimelapseQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    if query.season_id.is_some_and(|id| id <= 0) {
        return api_err(StatusCode::BAD_REQUEST, "シーズンIDが不正です");
    }
    let cached = || {
        let current = state.current_season_id();
        let id = query.season_id.unwrap_or(current);
        let ttl = std::time::Duration::from_secs(if id == current { 3 } else { 60 });
        let cache = state.timelapse_frames_cache.read();
        let (at, payload) = cache.get(&id)?;
        (at.elapsed() < ttl).then(|| {
            ([(header::CONTENT_TYPE, "application/json")], payload.clone()).into_response()
        })
    };
    if let Some(response) = cached() {
        return response;
    }
    let _refresh = state.timelapse_frames_refresh_lock.lock().await;
    if let Some(response) = cached() {
        return response;
    }
    let epoch = state.timelapse_frames_epoch.load(std::sync::atomic::Ordering::Acquire);
    let (mut snapshot, season) = match timelapse_snapshot(&state, query).await {
        Ok(result) => result,
        Err(r) => return r,
    };
    let season_id = season.season_id;
    let rows = match sqlx::query_as::<_, TimelapseFrameMeta>(
        r#"
        SELECT id, tick_number, board_width, board_height, created_at, max_layers, assimilation_required_ticks,
               COALESCE(content_hash, hex(substr(snapshot_gz, 1, 16)) || '-' || LENGTH(snapshot_gz) || '-' || created_at) AS content_hash,
               last_event_id
        FROM timelapse_frames
        WHERE season_id = ?
        ORDER BY id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *snapshot)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("タイムラプスフレーム一覧取得失敗", e),
    };

    let factions = match fetch_timelapse_factions(&mut snapshot, season_id).await {
        Ok(factions) => factions,
        Err(e) => return api_internal_err("タイムラプス勢力履歴取得失敗", e),
    };

    let alliance_history = match fetch_timelapse_alliance_history(&mut snapshot, season_id).await {
        Ok(history) => history,
        Err(e) => return api_internal_err("タイムラプス同盟履歴取得失敗", e),
    };

    let (diplomacy_snapshots, events) =
        match crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut snapshot, season_id)
            .await
        {
            Ok(data) => data,
            Err(e) => return api_internal_err("タイムラプス外交履歴取得失敗", e),
        };

    drop(snapshot);
    #[derive(Serialize)]
    struct FrameList {
        season: TimelapseSeason,
        frames: Vec<TimelapseFrameMeta>,
        factions: Vec<TimelapseFactionMeta>,
        #[serde(skip_serializing_if = "Option::is_none")]
        alliance_history: Option<Vec<TimelapseAllianceHistoryEntry>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        diplomacy_snapshots: Option<Vec<crate::db::timelapse_diplomacy::TimelapseDiplomacySnapshotEntry>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        events: Option<Vec<crate::db::timelapse_diplomacy::TimelapseEvent>>,
    }
    let list = FrameList {
        season,
        frames: rows,
        factions,
        alliance_history,
        diplomacy_snapshots: (!diplomacy_snapshots.is_empty()).then_some(diplomacy_snapshots),
        events: (!events.is_empty()).then_some(events),
    };
    let serialized = if list.frames.len() > 2_000 {
        match tokio::task::spawn_blocking(move || serde_json::to_vec(&list)).await {
            Ok(result) => result,
            Err(e) => return api_internal_err("タイムラプス一覧生成タスク失敗", e),
        }
    } else {
        serde_json::to_vec(&list)
    };
    let body_bytes = match serialized {
        Ok(v) => Bytes::from(v),
        Err(e) => return api_internal_err("タイムラプス一覧JSON生成失敗", e),
    };
    {
        let mut cache = state.timelapse_frames_cache.write();
        // 読み取り中にフレーム追加や保存期間変更があれば古い一覧を再登録しない。
        if state.timelapse_frames_epoch.load(std::sync::atomic::Ordering::Acquire) == epoch {
            if cache.len() >= 4 && !cache.contains_key(&season_id) {
                if let Some((&oldest, _)) = cache.iter().min_by_key(|(_, (at, _))| *at) {
                    cache.remove(&oldest);
                }
            }
            cache.insert(season_id, (std::time::Instant::now(), body_bytes.clone()));
        }
    }
    ([(header::CONTENT_TYPE, "application/json")], body_bytes).into_response()
}

pub(crate) enum VerifyFullFrameError {
    Busy,
    Failed(String),
}

struct InflightVerifyGuard {
    inflight: Arc<parking_lot::Mutex<crate::timelapse::FullFrameVerifyInflightMap>>,
    key: ([u8; 32], bool),
    tx: Option<tokio::sync::watch::Sender<Option<crate::timelapse::FullFrameVerifyResult>>>,
}

impl InflightVerifyGuard {
    fn finish(mut self, result: crate::timelapse::FullFrameVerifyResult) {
        self.inflight.lock().remove(&self.key);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(result));
        }
    }
}

impl Drop for InflightVerifyGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            self.inflight.lock().remove(&self.key);
            let _ = tx.send(Some(Err("全量フレーム検証が中断されました".to_string())));
        }
    }
}

/// 同一の圧縮実体・寸法の全量フレーム検証をキャッシュ＋同時要求共有で 1 回に抑える。
/// 差分フレームとは独立した復旧枠 (`timelapse_full_frame_sem`) を維持する。
pub(crate) async fn verify_full_frame_shared(
    state: &Arc<AppState>,
    board_width: usize,
    board_height: usize,
    gz: &[u8],
    need_hash: bool,
) -> Result<Option<String>, VerifyFullFrameError> {
    let key = crate::timelapse::full_frame_verify_key(board_width, board_height, gz);

    // 1. 検証済み LRU キャッシュを確認
    if let Some(outcome) = state.timelapse_full_verify_cache.lock().get(&key, need_hash) {
        return Ok(match outcome {
            crate::timelapse::FullFrameVerifyOutcome::WithHash(h) => Some(h),
            crate::timelapse::FullFrameVerifyOutcome::SizeOnly => None,
        });
    }

    // 2. 既に同一実体・寸法の検証が進行中ならその結果を待つ（ハッシュ不要要求はハッシュ付き進行にも相乗り可）
    let existing_rx = {
        let inflight = state.timelapse_full_verify_inflight.lock();
        inflight
            .get(&(key, need_hash))
            .cloned()
            .or_else(|| {
                if !need_hash {
                    inflight.get(&(key, true)).cloned()
                } else {
                    None
                }
            })
    };
    if let Some(mut rx) = existing_rx {
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res.map_err(VerifyFullFrameError::Failed);
            }
            if rx.changed().await.is_err() {
                return Err(VerifyFullFrameError::Failed(
                    "全量フレーム検証の待機が中断されました".to_string(),
                ));
            }
        }
    }

    // 3. 差分の復元が混雑していても全量フレームから再開できるよう独立セマフォを取得
    let Ok(permit) = state.timelapse_full_frame_sem.clone().try_acquire_owned() else {
        return Err(VerifyFullFrameError::Busy);
    };

    // セマフォ取得の間に別タスクが開始・完了した可能性を再チェック
    if let Some(outcome) = state.timelapse_full_verify_cache.lock().get(&key, need_hash) {
        return Ok(match outcome {
            crate::timelapse::FullFrameVerifyOutcome::WithHash(h) => Some(h),
            crate::timelapse::FullFrameVerifyOutcome::SizeOnly => None,
        });
    }
    let inflight_key = (key, need_hash);
    let (guard, wait_rx) = {
        let mut inflight = state.timelapse_full_verify_inflight.lock();
        if let Some(rx) = inflight.get(&inflight_key).cloned().or_else(|| {
            if !need_hash {
                inflight.get(&(key, true)).cloned()
            } else {
                None
            }
        }) {
            (None, Some(rx))
        } else {
            let (tx, rx) = tokio::sync::watch::channel(None);
            inflight.insert(inflight_key, rx);
            (
                Some(InflightVerifyGuard {
                    inflight: Arc::clone(&state.timelapse_full_verify_inflight),
                    key: inflight_key,
                    tx: Some(tx),
                }),
                None,
            )
        }
    };
    if let Some(mut rx) = wait_rx {
        drop(permit);
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res.map_err(VerifyFullFrameError::Failed);
            }
            if rx.changed().await.is_err() {
                return Err(VerifyFullFrameError::Failed(
                    "全量フレーム検証の待機が中断されました".to_string(),
                ));
            }
        }
    }
    let guard = guard.expect("guard must exist when not waiting");

    let gz_owned = gz.to_vec();
    let res = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if need_hash {
            crate::timelapse::full_frame_content_hash(board_width, board_height, &gz_owned)
                .map(Some)
        } else {
            crate::timelapse::full_frame_verify_size_only(board_width, board_height, &gz_owned)
                .map(|()| None)
        }
    })
    .await
    .map_err(|e| format!("タイムラプス全量検証タスク失敗: {}", e))
    .and_then(|r| r);

    if let Ok(ref hash_opt) = res {
        let outcome = match hash_opt {
            Some(h) => crate::timelapse::FullFrameVerifyOutcome::WithHash(h.clone()),
            None => crate::timelapse::FullFrameVerifyOutcome::SizeOnly,
        };
        state.timelapse_full_verify_cache.lock().insert(key, outcome);
    }
    guard.finish(res.clone());
    res.map_err(VerifyFullFrameError::Failed)
}

// 準備の失敗・要求キャンセルでも候補を消し、待機者には送信側の切断を通知する。
struct DeltaPreparation<'a> {
    state: &'a AppState,
    candidate: crate::timelapse::DeltaCandidate,
    tx: tokio::sync::watch::Sender<Option<crate::timelapse::PreparedDelta>>,
}

impl Drop for DeltaPreparation<'_> {
    fn drop(&mut self) {
        self.state.delta_preparing.lock().remove(&self.candidate);
    }
}

pub async fn get_timelapse_frame(
    axum::extract::Query(query): axum::extract::Query<TimelapseQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(frame_id): Path<i64>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let req_version = query
        .v
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let (mut snapshot, season) = match timelapse_snapshot(&state, query).await {
        Ok(result) => result,
        Err(r) => return r,
    };
    let season_id = season.season_id;
    let row = match sqlx::query(
        "SELECT board_width, board_height, encoding, keyframe_id, content_hash,
                hex(substr(snapshot_gz, 1, 16)) || '-' || LENGTH(snapshot_gz) || '-' || created_at AS fallback_hash,
                CASE WHEN encoding = ? THEN snapshot_gz END AS snapshot_gz
         FROM timelapse_frames WHERE id = ? AND season_id = ?",
    )
    .bind(crate::timelapse::TIMELAPSE_ENCODING_FULL)
    .bind(frame_id)
    .bind(season_id)
    .fetch_optional(&mut *snapshot)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_err(StatusCode::NOT_FOUND, "タイムラプスフレームが見つかりません"),
        Err(e) => return api_internal_err("タイムラプスフレーム取得失敗", e),
    };

    let board_width: i64 = row.get("board_width");
    let board_height: i64 = row.get("board_height");
    let (Ok(board_width_usize), Ok(board_height_usize)) =
        (usize::try_from(board_width), usize::try_from(board_height))
    else {
        return api_internal_err(
            "タイムラプス盤面サイズ不正",
            format!("{}x{}", board_width, board_height),
        );
    };
    if let Err(e) = crate::timelapse::expected_board_raw_bytes(board_width_usize, board_height_usize) {
        return api_internal_err("タイムラプス盤面サイズ不正", e);
    }
    let encoding: i64 = row.get("encoding");
    let keyframe_id: Option<i64> = row.get("keyframe_id");
    let stored_hash: Option<String> = row.get("content_hash");
    let fallback_hash: String = row.get("fallback_hash");
    let stored_is_strong = stored_hash
        .as_deref()
        .is_some_and(crate::state::is_strong_timelapse_content_hash);
    let listed_hash = stored_hash.as_deref().unwrap_or(fallback_hash.as_str());

    let version_mismatch_resp = |msg: &'static str| -> Response {
        let mut resp = api_err(StatusCode::CONFLICT, msg);
        resp.headers_mut().insert(
            HeaderName::from_static("x-timelapse-version-mismatch"),
            HeaderValue::from_static("1"),
        );
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp
    };
    if let Some(req_v) = req_version.as_deref() {
        if req_v != listed_hash {
            return version_mismatch_resp(
                "タイムラプスフレームの版が一致しません。タイムラプス一覧を再取得してください",
            );
        }
    }

    let (gz, actual_hash): (axum::body::Bytes, Option<String>) =
        if encoding == crate::timelapse::TIMELAPSE_ENCODING_FULL {
            drop(snapshot);
            let data: Vec<u8> = row.get("snapshot_gz");
            if data.is_empty() {
                return api_internal_err(
                    "タイムラプスフレームのデータが空です",
                    format!("frame_id={}", frame_id),
                );
            }
            // 待機中の全量フレーム圧縮データ読み込み総量を制限する
            let Ok(_wait_permit) = state
                .timelapse_full_verify_wait_sem
                .clone()
                .try_acquire_owned()
            else {
                return api_err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "タイムラプス復元処理が混雑しています。少し待ってから再試行してください",
                );
            };
            match verify_full_frame_shared(
                &state,
                board_width_usize,
                board_height_usize,
                &data,
                stored_is_strong,
            )
            .await
            {
                Ok(hash) => (data.into(), hash),
                Err(VerifyFullFrameError::Busy) => {
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "タイムラプス復元処理が混雑しています。少し待ってから再試行してください",
                    );
                }
                Err(VerifyFullFrameError::Failed(e)) => {
                    return api_internal_err("タイムラプス全量フレーム検証失敗", e);
                }
            }
        } else if encoding == crate::timelapse::TIMELAPSE_ENCODING_DELTA {
        let Some(kf_id) = keyframe_id.filter(|&id| id > 0 && id < frame_id) else {
            return api_internal_err(
                "タイムラプス差分フレームのキーフレーム参照が不正です",
                format!("frame_id={}, keyframe_id={:?}", frame_id, keyframe_id),
            );
        };
        // 復元用の圧縮データを読み込む前に同時実行数を制限する。
        let Ok(read_permit) = state.delta_read_slots.clone().try_acquire_owned() else {
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "タイムラプス復元処理が混雑しています。少し待ってから再試行してください",
            );
        };
        // 空き枠を先に予約する。満杯時は合流の可能性がある要求だけに厳密照合を許す。
        // 同じID・表示版でもDB差替えで内容は変わり得るので、この時点では共有しない。
        let busy = || api_err(StatusCode::SERVICE_UNAVAILABLE, "タイムラプス復元処理が混雑しています。少し待ってから再試行してください");
        let candidate = (season_id, frame_id, kf_id, listed_hash.to_owned());
        let (reserved, leader, pending) = {
            let mut preparing = state.delta_preparing.lock();
            if let Some(rx) = preparing.get(&candidate) {
                (None, None, Some(rx.clone()))
            } else if let Ok(permit) = state.timelapse_frame_sem.clone().try_acquire_owned() {
                let (tx, rx) = tokio::sync::watch::channel(None);
                preparing.insert(candidate.clone(), rx);
                (Some(permit), Some(DeltaPreparation { state: &state, candidate, tx }), None)
            } else if state.delta_flights.lock().keys().any(|(s, f, k, v, _)| {
                (*s, *f, *k) == (season_id, frame_id, kf_id) && v == listed_hash
            }) {
                (None, None, None)
            } else {
                return busy();
            }
        };
        #[cfg(test)]
        state.delta_chain_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let chain_limit = (crate::timelapse::MAX_TIMELAPSE_DELTA_CHAIN_LEN as i64) + 2;
        let chain_rows = match sqlx::query(
            r#"
            SELECT id, board_width, board_height, encoding, keyframe_id, snapshot_gz
            FROM timelapse_frames
            WHERE season_id = ? AND id >= ? AND id <= ?
            ORDER BY id ASC
            LIMIT ?
            "#,
        )
        .bind(season_id)
        .bind(kf_id)
        .bind(frame_id)
        .bind(chain_limit)
        .fetch_all(&mut *snapshot)
        .await
        {
            Ok(rows) => rows,
            Err(e) => return api_internal_err("タイムラプス差分チェイン取得失敗", e),
        };

        drop(snapshot);
        if chain_rows.len() < 2
            || chain_rows.len() > crate::timelapse::MAX_TIMELAPSE_DELTA_CHAIN_LEN + 1
        {
            return api_internal_err(
                "タイムラプス差分チェイン長が不正です",
                format!("frame_id={}, len={}", frame_id, chain_rows.len()),
            );
        }

        let first = &chain_rows[0];
        let first_id: i64 = first.get("id");
        let first_width: i64 = first.get("board_width");
        let first_height: i64 = first.get("board_height");
        let first_enc: i64 = first.get("encoding");
        if first_id != kf_id
            || first_width != board_width
            || first_height != board_height
            || first_enc != crate::timelapse::TIMELAPSE_ENCODING_FULL
        {
            return api_internal_err(
                "タイムラプス基準キーフレームが欠損または不整合です",
                format!(
                    "expected_kf={}, got_id={}, enc={}",
                    kf_id, first_id, first_enc
                ),
            );
        }
        let kf_gz: Vec<u8> = first.get("snapshot_gz");
        if kf_gz.is_empty() {
            return api_internal_err(
                "タイムラプス基準キーフレームのデータが空です",
                format!("frame_id={}, kf_id={}", frame_id, kf_id),
            );
        }

        let mut delta_gz_chain = Vec::with_capacity(chain_rows.len() - 1);
        for r in &chain_rows[1..] {
            let r_width: i64 = r.get("board_width");
            let r_height: i64 = r.get("board_height");
            let r_enc: i64 = r.get("encoding");
            let r_kf: Option<i64> = r.get("keyframe_id");
            if r_width != board_width
                || r_height != board_height
                || r_enc != crate::timelapse::TIMELAPSE_ENCODING_DELTA
                || r_kf != Some(kf_id)
            {
                return api_internal_err(
                    "タイムラプス差分チェインに不整合なフレームが含まれています",
                    format!(
                        "frame_id={}, row_id={}, enc={}, row_kf={:?}",
                        frame_id,
                        r.get::<i64, _>("id"),
                        r_enc,
                        r_kf
                    ),
                );
            }
            let delta_gz: Vec<u8> = r.get("snapshot_gz");
            if delta_gz.is_empty() {
                return api_internal_err(
                    "タイムラプス差分フレームのデータが空です",
                    format!("frame_id={}, row_id={}", frame_id, r.get::<i64, _>("id")),
                );
            }
            delta_gz_chain.push(delta_gz);
        }
        let last_id: i64 = chain_rows.last().map(|r| r.get("id")).unwrap_or(0);
        if last_id != frame_id {
            return api_internal_err(
                "タイムラプス差分チェインの末尾が要求フレームと一致しません",
                format!("expected={}, got={}", frame_id, last_id),
            );
        }

        let ids: Vec<i64> = chain_rows.iter().map(|row| row.get("id")).collect();
        drop(chain_rows);
        // 復元後に同一IDが再利用されても合流させない。読取TX内の全圧縮列からキーを作る。
        #[cfg(test)]
        {
            let gate = state.prepare_gate.lock().clone();
            if let Some((ready, resume)) = gate {
                ready.add_permits(1);
                if leader.is_some() { resume.notified().await; }
            }
        }
        let prepared = tokio::task::spawn_blocking(move || {
            let read = read_permit;
            let keys = crate::timelapse::frame_chain_keys(
                season_id, &ids, board_width_usize, board_height_usize, &kf_gz, &delta_gz_chain,
            );
            (keys[ids.len() - 1], keys, kf_gz, delta_gz_chain, read)
        }).await;
        let (digest, keys, kf_gz, delta_gz_chain, read) = match prepared {
            Ok(data) => data,
            Err(e) => return api_internal_err("タイムラプス差分照合失敗", e),
        };
        let key = (season_id, frame_id, kf_id, listed_hash.to_owned(), digest);
        // 同一候補でも自分の読み取りTXで算出した実体キーが一致した場合だけ結果を共有する。
        let shared = if let Some(mut pending) = pending {
            let ready = pending.wait_for(Option::is_some).await.ok().and_then(|v| v.clone());
            ready.and_then(|(other, rx)| (other == digest).then_some(rx))
        } else { None };
        let mut rx = if let Some(rx) = shared {
            drop((keys, kf_gz, delta_gz_chain));
            rx
        } else {
            let mut flights = state.delta_flights.lock();
            if let Some(rx) = flights.get(&key) {
                drop((reserved, keys, kf_gz, delta_gz_chain));
                rx.clone()
            } else {
                let Some(permit) = reserved.or_else(|| state.timelapse_frame_sem.clone().try_acquire_owned().ok()) else {
                    return busy();
                };
                let (tx, rx) = tokio::sync::watch::channel(None);
                flights.insert(key.clone(), rx.clone());
                let state = state.clone();
                #[cfg(test)]
                let gate = state.delta_gate.lock().clone();
                // GET の切断後も他の待機者に結果を返し、失敗・panic 時も登録を解除する。
                tokio::spawn(async move {
                    #[cfg(test)]
                    {
                        if let Some((id, _, resume)) = gate {
                            if id == frame_id { resume.notified().await; }
                        }
                    }
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        crate::timelapse::restore_prepared_response(
                            &crate::timelapse::FRAME_CACHE, &keys,
                            board_width_usize, board_height_usize, &kf_gz, &delta_gz_chain,
                        ).map(|(gz, hash, _)| (gz.into(), hash))
                    }).await.unwrap_or_else(|e| Err(e.to_string()));
                    state.delta_flights.lock().remove(&key);
                    tx.send_replace(Some(result));
                });
                rx
            }
        };
        drop(read);
        if let Some(leader) = leader {
            leader.tx.send_replace(Some((digest, rx.clone())));
        }
        #[cfg(test)]
        if let Some((id, joined, _)) = state.delta_gate.lock().as_ref() {
            if *id == frame_id { joined.add_permits(1); }
        }
        let wait = async {
            rx.wait_for(Option::is_some).await.ok().and_then(|result| result.clone())
        };
        match tokio::time::timeout(std::time::Duration::from_secs(15), wait).await {
            Ok(Some(Ok((gz, hash)))) => (gz, Some(hash)),
            Ok(Some(Err(e))) => return api_internal_err("タイムラプス差分フレーム復元失敗", e),
            _ => return busy(),
        }
    } else {
        return api_internal_err("未対応のタイムラプスエンコード形式です", encoding);
    };

    if stored_is_strong && actual_hash.as_deref() != Some(listed_hash) {
        return version_mismatch_resp(
            "タイムラプスフレームの復元内容が一覧の版と一致しません。タイムラプス一覧を再取得してください",
        );
    }
    let allow_immutable = req_version.is_some() && stored_is_strong;
    let mut resp = Response::new(axum::body::Body::from(gz));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp.headers_mut().insert(
        header::CONTENT_ENCODING,
        HeaderValue::from_static("gzip"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if allow_immutable {
            "public, max-age=3600, immutable"
        } else {
            "no-cache"
        }),
    );
    if let Ok(val) = HeaderValue::from_str(&board_width.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-width"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&board_height.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-height"), val);
    }
    resp
}

/// 指定シーズン（省略時は今期）のタイムラプス全フレームと勢力メタデータを TLB1 (v2) バイナリ形式でストリーミング出力する
pub async fn export_timelapse_bundle(
    axum::extract::Query(query): axum::extract::Query<TimelapseQuery>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    struct TimelapseExportIpGuard {
        active_ips: Arc<dashmap::DashSet<String>>,
        ip: String,
    }
    impl Drop for TimelapseExportIpGuard {
        fn drop(&mut self) {
            self.active_ips.remove(&self.ip);
        }
    }

    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_timelapse_export_rate_limit(&state, &ip) {
        return r;
    }
    // 同一 IP によるグローバル同時実行枠の独占を防ぐため、1 IP あたり同時 1 接続に制限する
    if !state.timelapse_export_active_ips.insert(ip.clone()) {
        return api_err(
            StatusCode::TOO_MANY_REQUESTS,
            "このIPからのタイムラプス保存が既に実行中です。完了後に再試行してください",
        );
    }
    let ip_guard = TimelapseExportIpGuard {
        active_ips: Arc::clone(&state.timelapse_export_active_ips),
        ip,
    };
    let Ok(export_permit) = Arc::clone(&state.timelapse_export_semaphore).try_acquire_owned() else {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "タイムラプス保存が混み合っています。しばらく待ってから再試行してください",
        );
    };
    let (mut snapshot, season) = match timelapse_snapshot(&state, query).await {
        Ok(result) => result,
        Err(r) => return r,
    };
    let season_id = season.season_id;
    let rows = match sqlx::query(
        r#"
        SELECT id, tick_number, board_width, board_height, created_at, encoding, keyframe_id, content_hash,
               max_layers, assimilation_required_ticks, last_event_id, LENGTH(snapshot_gz) AS gz_len
        FROM timelapse_frames
        WHERE season_id = ?
        ORDER BY id ASC
        "#,
    )
    .bind(season_id)
    .fetch_all(&mut *snapshot)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("タイムラプスバンドル一覧取得失敗", e),
    };

    if rows.is_empty() {
        return api_err(StatusCode::NOT_FOUND, "タイムラプス履歴がありません");
    }

    let mut frames = Vec::with_capacity(rows.len());
    let mut frame_ids_and_lens = Vec::with_capacity(rows.len());
    let mut total_gz_bytes: u64 = 0;
    let mut last_keyframe: Option<(i64, i64, i64)> = None;
    let mut delta_count = 0;

    for r in rows {
        let id: i64 = r.get("id");
        if !(1..=9_007_199_254_740_991).contains(&id) {
            return api_internal_err("ビューアで扱えないタイムラプスフレームIDです", id);
        }
        let board_width: i64 = r.get("board_width");
        let board_height: i64 = r.get("board_height");
        let (Ok(bw_usize), Ok(bh_usize)) =
            (usize::try_from(board_width), usize::try_from(board_height))
        else {
            return api_internal_err(
                "タイムラプス盤面サイズ不正",
                format!("frame_id={}, {}x{}", id, board_width, board_height),
            );
        };
        if let Err(e) = crate::timelapse::expected_board_raw_bytes(bw_usize, bh_usize) {
            return api_internal_err(
                "タイムラプス盤面サイズ不正",
                format!("frame_id={}: {}", id, e),
            );
        }
        let gz_len_i64: i64 = r.get("gz_len");
        let Ok(gz_len) = u32::try_from(gz_len_i64) else {
            return api_internal_err("タイムラプスフレーム長不正", gz_len_i64);
        };
        if gz_len == 0 {
            return api_internal_err(
                "タイムラプスフレームのデータが空です",
                format!("frame_id={}", id),
            );
        }
        let encoding_i64: i64 = r.get("encoding");
        let encoding = match encoding_i64 {
            crate::timelapse::TIMELAPSE_ENCODING_FULL => 0u8,
            crate::timelapse::TIMELAPSE_ENCODING_DELTA => 1u8,
            other => return api_internal_err("未対応のタイムラプスエンコード形式です", other),
        };
        let keyframe_id: Option<i64> = if encoding == 0 {
            last_keyframe = Some((id, board_width, board_height));
            delta_count = 0;
            None
        } else {
            delta_count += 1;
            if delta_count > crate::timelapse::MAX_TIMELAPSE_DELTA_CHAIN_LEN {
                return api_internal_err("タイムラプス差分チェインが上限を超えています", id);
            }
            let kf_id: Option<i64> = r.get("keyframe_id");
            if !kf_id.is_some_and(|k| k > 0 && k < id && last_keyframe == Some((k, board_width, board_height))) {
                return api_internal_err(
                    "タイムラプス差分フレームのキーフレーム参照が不正です",
                    format!(
                        "frame_id={}, keyframe_id={:?}, board_width={}x{}, last_keyframe={:?}",
                        id, kf_id, board_width, board_height, last_keyframe
                    ),
                );
            }
            kf_id
        };
        total_gz_bytes = total_gz_bytes.saturating_add(gz_len as u64);
        if total_gz_bytes > crate::state::MAX_TIMELAPSE_BUNDLE_GZ_BYTES {
            return api_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "このシーズンはHTML保存の上限（圧縮後512 MiB）を超えています。画面上では再生できます",
            );
        }
        let max_layers: Option<u8> = r.get::<Option<i64>, _>("max_layers").and_then(|v| u8::try_from(v).ok());
        let assimilation_required_ticks: Option<u8> = r
            .get::<Option<i64>, _>("assimilation_required_ticks")
            .and_then(|v| u8::try_from(v).ok());
        frames.push(TimelapseBundleFrameMeta {
            id,
            tick_number: r.get("tick_number"),
            board_width,
            board_height,
            created_at: r.get("created_at"),
            gz_len,
            encoding,
            keyframe_id,
            content_hash: r.get::<Option<String>, _>("content_hash")
                .filter(|hash| crate::state::is_strong_timelapse_content_hash(hash)),
            max_layers,
            assimilation_required_ticks,
            last_event_id: r.get("last_event_id"),
        });
        frame_ids_and_lens.push((id, gz_len as usize));
    }

    let factions = match fetch_timelapse_factions(&mut snapshot, season_id).await {
        Ok(factions) => factions,
        Err(e) => return api_internal_err("タイムラプス勢力履歴取得失敗", e),
    };

    let alliance_history = match fetch_timelapse_alliance_history(&mut snapshot, season_id).await {
        Ok(history) => history,
        Err(e) => return api_internal_err("タイムラプス同盟履歴取得失敗", e),
    };

    let (diplomacy_snapshots, events) =
        match crate::db::timelapse_diplomacy::fetch_timelapse_diplomacy_data(&mut snapshot, season_id)
            .await
        {
            Ok(data) => data,
            Err(e) => return api_internal_err("タイムラプス外交履歴取得失敗", e),
        };

    // 配信待ちの間は WAL の読み取り位置を固定しない。
    drop(snapshot);
    let pool = state.pool.clone();
    let header_obj = TimelapseBundleHeader {
        version: 2,
        season_id,
        season_number: season.season_number,
        exported_at: Utc::now().to_rfc3339(),
        max_layers: season.max_layers,
        assimilation_required_ticks: season.assimilation_required_ticks,
        factions,
        alliance_history,
        frames,
        diplomacy_snapshots: (!diplomacy_snapshots.is_empty()).then_some(diplomacy_snapshots),
        events: (!events.is_empty()).then_some(events),
    };
    // 同じバッファに長さを後書きし、大きなヘッダの再コピーを避ける。
    let encode = move || -> std::io::Result<Vec<u8>> {
        let mut bytes = b"TLB1\0\0\0\0".to_vec();
        serde_json::to_writer(&mut bytes, &header_obj)?;
        let len = u32::try_from(bytes.len() - 8).map_err(std::io::Error::other)?;
        bytes[4..8].copy_from_slice(&len.to_le_bytes());
        Ok(bytes)
    };
    let result = if frame_ids_and_lens.len() > 2_000 {
        tokio::task::spawn_blocking(encode).await.unwrap_or_else(|e| Err(std::io::Error::other(e)))
    } else {
        encode()
    };
    let prefix = match result {
        // クライアントの MAX_TIMELAPSE_BUNDLE_HEADER_BYTES と揃える。
        Ok(bytes) if bytes.len() - 8 > 64 * 1024 * 1024 => {
            return api_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "タイムラプスのメタデータがHTML保存の上限（64 MiB）を超えています",
            );
        }
        Ok(bytes) => bytes,
        Err(e) => return api_internal_err("タイムラプスヘッダ生成失敗", e),
    };
    let total_len = (prefix.len() as u64).saturating_add(total_gz_bytes);

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);

    let mut shutdown_rx = state.subscribe_shutdown();
    tokio::spawn(async move {
        let _export_permit = export_permit;
        // watch::Sender が drop されただけでシャットダウンと誤認しないよう、値が true になった時のみ完了する
        async fn wait_for_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
            if *rx.borrow() {
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    return;
                }
            }
            std::future::pending::<()>().await;
        }
        #[derive(Default)]
        struct TransferRate {
            wait: std::time::Duration,
            bytes: u64,
        }

        async fn send_chunks(
            rate: &mut TransferRate,
            tx: &tokio::sync::mpsc::Sender<std::io::Result<Bytes>>,
            shutdown_rx: &mut tokio::sync::watch::Receiver<bool>,
            mut data: Bytes,
        ) -> bool {
            const MIN_BYTES_PER_SEC: u64 = 64 * 1024;
            const CHUNK_SIZE: usize = 64 * 1024;
            let timeout =
                std::time::Duration::from_secs(crate::state::TIMELAPSE_BUNDLE_CHUNK_SEND_TIMEOUT_SECS);
            while !data.is_empty() {
                // 大きなフレームでも読み取りの進捗を検出できるよう、コピーせず分割する。
                let chunk = data.split_to(data.len().min(CHUNK_SIZE));
                let len = chunk.len() as u64;
                // DB 取得やフレーム準備を除き、チャネルへの送信待ちだけを累積する。
                let started = tokio::time::Instant::now();
                tokio::select! {
                    biased;
                    _ = wait_for_shutdown(shutdown_rx) => return false,
                    res = tokio::time::timeout(timeout, tx.send(Ok(chunk))) => match res {
                        Ok(Ok(())) => {}
                        Ok(Err(_)) => return false,
                        Err(_) => {
                            let _ = tx.try_send(Err(std::io::Error::new(
                                std::io::ErrorKind::TimedOut,
                                "タイムラプスバンドルの送信が停滞したため中断しました",
                            )));
                            return false;
                        }
                    }
                }
                rate.wait += started.elapsed();
                rate.bytes += len;
                if rate.wait >= timeout
                    && u128::from(rate.bytes) * 1_000_000_000
                        < rate.wait.as_nanos() * u128::from(MIN_BYTES_PER_SEC)
                {
                    let _ = tx.try_send(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "タイムラプスバンドルの受信速度が下限を下回ったため中断しました",
                    )));
                    return false;
                }
            }
            true
        }

        let mut rate = TransferRate::default();
        let stream_res = tokio::time::timeout(
            std::time::Duration::from_secs(crate::state::TIMELAPSE_BUNDLE_STREAM_TIMEOUT_SECS),
            async {
                if *shutdown_rx.borrow() {
                    return;
                }
                if !send_chunks(&mut rate, &tx, &mut shutdown_rx, Bytes::from(prefix)).await {
                    return;
                }

                let mut remaining = frame_ids_and_lens.as_slice();
                while !remaining.is_empty() {
                    let (chunk, rest) = remaining.split_at(export_batch_len(remaining));
                    remaining = rest;
                    if *shutdown_rx.borrow() {
                        return;
                    }
                    let first_id = chunk[0].0;
                    let last_id = chunk[chunk.len() - 1].0;
                    let fetch_fut = sqlx::query(
                        r#"
                        SELECT id, snapshot_gz
                        FROM timelapse_frames
                        WHERE season_id = ? AND id >= ? AND id <= ?
                        ORDER BY id ASC
                        "#,
                    )
                    .bind(season_id)
                    .bind(first_id)
                    .bind(last_id)
                    .fetch_all(&pool);
                    let fetched_rows = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut shutdown_rx) => return,
                        res = fetch_fut => match res {
                            Ok(rows) => rows,
                            Err(e) => {
                                let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                                return;
                            }
                        },
                    };

                    let mut row_iter = fetched_rows.into_iter().peekable();
                    for &(frame_id, expected_len) in chunk {
                        while row_iter
                            .peek()
                            .is_some_and(|r| r.get::<i64, _>("id") < frame_id)
                        {
                            row_iter.next();
                        }
                        let Some(r) = row_iter.next_if(|r| r.get::<i64, _>("id") == frame_id)
                        else {
                            let _ = tx
                                .send(Err(std::io::Error::new(
                                    std::io::ErrorKind::NotFound,
                                    "タイムラプスフレームが送信途中で削除されました",
                                )))
                                .await;
                            return;
                        };
                        let gz = r.get::<Vec<u8>, _>("snapshot_gz");
                        if gz.len() != expected_len {
                            let _ = tx
                                .send(Err(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "タイムラプスフレームのサイズが一致しません",
                                )))
                                .await;
                            return;
                        }
                        if !send_chunks(&mut rate, &tx, &mut shutdown_rx, Bytes::from(gz)).await {
                            return;
                        }
                    }
                }
            },
        )
        .await;

        if stream_res.is_err() {
            let _ = tx.try_send(Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "タイムラプスバンドルの送信がタイムアウトしました",
            )));
        }
    });

    let stream = futures_util::stream::unfold((rx, ip_guard), |(mut rx, guard)| async move {
        rx.recv().await.map(|item| (item, (rx, guard)))
    });
    let mut resp = Response::new(axum::body::Body::from_stream(stream));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.seiryokuzu.timelapse-bundle"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    if let Ok(val) = HeaderValue::from_str(&total_len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, val);
    }
    resp
}

// 予算を超える単独フレームも必ず1件ずつ送る。
fn export_batch_len(frames: &[(i64, usize)]) -> usize {
    let mut bytes = 0usize;
    for (i, &(_, len)) in frames.iter().take(64).enumerate() {
        bytes = bytes.saturating_add(len);
        if i > 0 && bytes > 4 * 1024 * 1024 {
            return i;
        }
    }
    frames.len().min(64)
}

#[test]
fn export_batch_respects_bytes_and_count() {
    assert_eq!(export_batch_len(&[(1, 1); 65]), 64);
    assert_eq!(export_batch_len(&[(1, 1 << 21); 3]), 2);
    assert_eq!(export_batch_len(&[(1, 1 << 23); 2]), 1);
}

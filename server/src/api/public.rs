use super::*;

// ============================================================
// シーズン・盤面スナップショット・ランキング API
// ============================================================

pub async fn season_status(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    // 盤面・日程・フェーズの公開中に新旧の値を混ぜない。通常の塗り操作とは排他しない。
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let now = Utc::now();
    let phase = state.phase_at(now);
    let rules = state.current_game_rules();
    let settlement_elapsed = state.point_settlement_elapsed_ticks.load(Ordering::Acquire);
    let next_settlement_in = rules
        .point_settlement_interval_ticks
        .saturating_sub(settlement_elapsed)
        .max(1);
    let next_season_start_unix = state.next_season_start_unix_at(now);
    let map_params = state.current_map_params();
    static PALETTE_HEX: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let palette_hex = PALETTE_HEX.get_or_init(|| {
        PALETTE
            .iter()
            .map(|[r, g, b]| format!("#{:02X}{:02X}{:02X}", r, g, b))
            .collect()
    });
    let sea_hex = format!(
        "#{:02X}{:02X}{:02X}",
        SEA_COLOR_RGB[0], SEA_COLOR_RGB[1], SEA_COLOR_RGB[2]
    );
    Json(serde_json::json!({
        "season_id": state.current_season_id(),
        "map_generation": state.map_generation.load(Ordering::Acquire),
        "season_number": state.current_cycle_id(),
        "season_start_unix": state.refill_anchor_utc(state.current_schedule()).timestamp(),
        "phase": phase,
        "tick_number": state.tick_number_at(now),
        "max_ticks": rules.max_ticks,
        "next_tick_unix": state.next_refill_unix_at(now),
        "season_end_unix": state.season_end_unix_at(now),
        "next_season_start_unix": next_season_start_unix,
        "online_count": state.online_count.load(Ordering::Relaxed),
        "online_user_count": state.online_user_count(),
        "dev_mode": state.config.dev_mode,
        "invite_required": state.config.invite_code.is_some(),
        "turnstile_site_key": state.config.effective_turnstile_site_key(),
        "board_width": map_params.width,
        "board_height": map_params.height,
        "map_params": map_params,
        "size_limits": all_size_limits(),
        "ap_config": state.current_ap_config(),
        "effective_max_ap": state.effective_ap_bounds_at(now).0,
        "endgame_boost_active": state.is_endgame_ap_boost_active_at(now),
        "cost_config": state.current_cost_config(),
        "game_rules": state.current_game_rules(),
        "point_settlement_elapsed_ticks": settlement_elapsed,
        "next_point_settlement_in_ticks": next_settlement_in,
        "game_title": state.current_game_title(),
        "point_unit": state.current_point_unit(),
        "faction_name_max_len": state.current_faction_name_max_len(),
        "sea_color": sea_hex,
        "palette": palette_hex,
    }))
    .into_response()
}

/// オフライン中プレイヤー一覧の返却上限件数
const MAX_OFFLINE_USERS: usize = 200;

/// オフライン一覧に表示する直近切断ウィンドウ（秒）: 20時間
pub(crate) const OFFLINE_RECENT_WINDOW_SECS: i64 = 20 * 60 * 60;

/// オンライン中プレイヤー一覧レスポンスの 1 件分（公開情報のみ）
#[derive(Serialize)]
pub struct OnlineUserEntry {
    pub user_id: i64,
    pub username: String,
    pub faction_id: i64,
    pub faction_name: Option<String>,
    pub faction_color_id: Option<i64>,
}

/// オフライン中プレイヤー一覧レスポンスの 1 件分（公開情報のみ）
#[derive(Serialize)]
pub struct OfflineUserEntry {
    pub user_id: i64,
    pub username: String,
    pub faction_id: i64,
    pub faction_name: Option<String>,
    pub faction_color_id: Option<i64>,
    pub last_disconnected_at: Option<i64>,
}

struct PlayerSortKey {
    unaffiliated: bool,
    fname_lower: String,
    faction_id: i64,
    uname_lower: String,
}

impl PlayerSortKey {
    fn new(faction_id: i64, faction_name: Option<&str>, username: &str) -> Self {
        Self {
            unaffiliated: faction_id <= 0,
            fname_lower: faction_name.unwrap_or("").to_lowercase(),
            faction_id,
            uname_lower: username.to_lowercase(),
        }
    }
}

/// 勢力あり優先・勢力名・勢力ID・ユーザー名・user_id で事前小文字化キーを用いて決定論的に比較する
fn cmp_player_sort_key(
    ak: &PlayerSortKey,
    a_user_id: i64,
    a_username: &str,
    a_faction_name: Option<&str>,
    bk: &PlayerSortKey,
    b_user_id: i64,
    b_username: &str,
    b_faction_name: Option<&str>,
) -> std::cmp::Ordering {
    ak.unaffiliated
        .cmp(&bk.unaffiliated)
        .then_with(|| ak.fname_lower.cmp(&bk.fname_lower))
        .then_with(|| {
            a_faction_name
                .unwrap_or("")
                .cmp(b_faction_name.unwrap_or(""))
        })
        .then_with(|| ak.faction_id.cmp(&bk.faction_id))
        .then_with(|| ak.uname_lower.cmp(&bk.uname_lower))
        .then_with(|| a_username.cmp(b_username))
        .then_with(|| a_user_id.cmp(&b_user_id))
}

/// オンライン・オフラインユーザー一覧キャッシュの有効期間（秒）
const ONLINE_USERS_CACHE_TTL_SECS: u64 = 2;

/// 現在 WebSocket 接続中のログイン済みユニークユーザー一覧と、直近20時間以内にオンラインだったオフライン中ユーザー一覧（最近切断順）を返す（公開・レート制限・2秒singleflightキャッシュあり）
pub async fn list_online_users(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }

    let season_id = state.current_season_id();
    let ttl = std::time::Duration::from_secs(ONLINE_USERS_CACHE_TTL_SECS);
    if let Ok(json_bytes) = state.read_online_users_cache(season_id, ttl) {
        return ([(header::CONTENT_TYPE, "application/json")], json_bytes).into_response();
    }

    // キャッシュミス時は singleflight ロックで同時 SQL クエリを 1 回に集約する
    let _refresh_guard = state.online_users_refresh_lock.lock().await;
    // マップ再生成・シーズン切替をまたいで旧ユーザーの保留切断時刻を再採番後の別ユーザーへ結び付けないよう、
    // 世代確認・保留時刻退避・DB読み取りを season_lifecycle_lock.read 配下で同一世代に揃える。
    let lifecycle_guard = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let epoch_before = match state.read_online_users_cache(season_id, ttl) {
        Ok(json_bytes) => {
            return ([(header::CONTENT_TYPE, "application/json")], json_bytes).into_response();
        }
        Err(epoch) => epoch,
    };

    let online_id_set: std::collections::HashSet<i64> =
        state.current_online_user_ids().into_iter().collect();

    let offline_cutoff_unix = Utc::now().timestamp() - OFFLINE_RECENT_WINDOW_SECS;
    let cur_mgen = state.map_generation.load(Ordering::Acquire);
    // 定期保存と交差して pending_last_disconnected が削除されても切断時刻が消えないよう、
    // DB 読み取り前に保留中の ID と時刻をまとめて控える。
    let pending_disc_snapshot: std::collections::HashMap<i64, i64> = state
        .pending_last_disconnected
        .iter()
        .filter_map(|entry| {
            let (sid, generation, ts) = *entry.value();
            (sid == season_id && generation == cur_mgen).then_some((*entry.key(), ts))
        })
        .collect();
    // DB 未反映の切断とオンライン中のユーザーは主キーで補う。
    let mut active_ids: Vec<i64> = online_id_set.iter().copied().collect();
    active_ids.extend(
        pending_disc_snapshot
            .iter()
            .filter_map(|(&uid, &ts)| (ts >= offline_cutoff_unix).then_some(uid)),
    );
    let ids = match serde_json::to_string(&active_ids) {
        Ok(ids) => ids,
        Err(e) => return api_internal_err("オンラインユーザーID変換失敗", e),
    };
    let rows = match sqlx::query(
        "SELECT u.id AS user_id, u.username, \
         COALESCE(f.id, 0) AS faction_id, \
         f.name AS faction_name, \
         f.color_id AS faction_color_id, \
         u.last_disconnected_at \
         FROM users u \
         LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ? WHERE u.last_disconnected_at >= ? OR u.id IN (SELECT value FROM json_each(?))",
    )
    .bind(season_id)
    .bind(offline_cutoff_unix)
    .bind(ids)
    .fetch_all(&state.pool)
    .await
    {
        Ok(r) => r,
        Err(e) => return api_internal_err("オンラインユーザー一覧取得失敗", e),
    };
    drop(lifecycle_guard);

    #[derive(Serialize)]
    struct OnlineUsers {
        online_user_count: usize,
        users: Vec<OnlineUserEntry>,
        offline_user_count: usize,
        offline_users: Vec<OfflineUserEntry>,
    }

    let snapshot_state = Arc::clone(&state);
    let json_vec = match tokio::task::spawn_blocking(move || {
        let mut users_with_keys: Vec<(PlayerSortKey, OnlineUserEntry)> =
            Vec::with_capacity(online_id_set.len());
        let mut offline_with_keys: Vec<(i64, PlayerSortKey, OfflineUserEntry)> = Vec::new();

        for r in rows {
            let user_id: i64 = r.get("user_id");
            let username: String = r.get("username");
            let faction_id: i64 = r.get("faction_id");
            let faction_name: Option<String> = r.get("faction_name");
            let faction_color_id: Option<i64> = r.get("faction_color_id");

            if online_id_set.contains(&user_id) {
                let key = PlayerSortKey::new(faction_id, faction_name.as_deref(), &username);
                users_with_keys.push((
                    key,
                    OnlineUserEntry {
                        user_id,
                        username,
                        faction_id,
                        faction_name,
                        faction_color_id,
                    },
                ));
            } else {
                let db_last_disc: Option<i64> = r.get("last_disconnected_at");
                let snap_disc = pending_disc_snapshot.get(&user_id).copied();
                let live_disc = snapshot_state
                    .pending_last_disconnected
                    .get(&user_id)
                    .filter(|v| v.0 == season_id && v.1 == cur_mgen)
                    .map(|v| v.2);
                let pending_disc = match (snap_disc, live_disc) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                let last_disconnected_at = match (db_last_disc, pending_disc) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                // 直近20時間以内にオンラインだったユーザーのみオフライン欄へ含める（DB値と未フラッシュ値のマージ後に判定）
                let Some(ts) = last_disconnected_at else {
                    continue;
                };
                if ts < offline_cutoff_unix {
                    continue;
                }
                let key = PlayerSortKey::new(faction_id, faction_name.as_deref(), &username);
                offline_with_keys.push((
                    ts,
                    key,
                    OfflineUserEntry {
                        user_id,
                        username,
                        faction_id,
                        faction_name,
                        faction_color_id,
                        last_disconnected_at: Some(ts),
                    },
                ));
            }
        }

        // オンライン: 所属勢力ありを先頭に並べ、勢力名・勢力ID・ユーザー名・user_id で決定論的にソートする
        users_with_keys.sort_by(|(ak, a), (bk, b)| {
            cmp_player_sort_key(
                ak,
                a.user_id,
                &a.username,
                a.faction_name.as_deref(),
                bk,
                b.user_id,
                &b.username,
                b.faction_name.as_deref(),
            )
        });
        let users: Vec<OnlineUserEntry> = users_with_keys.into_iter().map(|(_, u)| u).collect();

        // オフライン: 最近切断順（降順） -> 同一時刻時は勢力/名前で決定論的にソートする
        offline_with_keys.sort_by(|(ats, ak, a), (bts, bk, b)| {
            bts.cmp(ats).then_with(|| {
                cmp_player_sort_key(
                    ak,
                    a.user_id,
                    &a.username,
                    a.faction_name.as_deref(),
                    bk,
                    b.user_id,
                    &b.username,
                    b.faction_name.as_deref(),
                )
            })
        });
        let mut offline_users: Vec<OfflineUserEntry> =
            offline_with_keys.into_iter().map(|(_, _, u)| u).collect();

        let offline_user_count = offline_users.len();
        offline_users.truncate(MAX_OFFLINE_USERS);

        serde_json::to_vec(&OnlineUsers {
            online_user_count: users.len(),
            users,
            offline_user_count,
            offline_users,
        })
    }).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return api_internal_err("オンラインユーザー一覧シリアライズ失敗", e),
        Err(e) => return api_internal_err("オンラインユーザー一覧変換タスク失敗", e),
    };
    let json_bytes = Bytes::from(json_vec);
    let _ = state.store_online_users_cache_if_fresh(season_id, epoch_before, json_bytes.clone());
    ([(header::CONTENT_TYPE, "application/json")], json_bytes).into_response()
}

/// 盤面バイナリを gzip 圧縮して高速配信（版別キャッシュ＋spawn_blocking圧縮＋スタンピード防止）
// 空の勢力一覧でも、配列形式を変えずに対応する盤面を識別できるようにする。
fn with_board_generation(mut response: Response, season: i64, map: u64) -> Response {
    response.headers_mut().insert(
        "x-board-generation",
        HeaderValue::from_str(&format!("{season}:{map}")).expect("numeric generation"),
    );
    response
}

pub async fn board_snapshot(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }

    const SNAPSHOT_MIN_REBUILD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
    let allow_stale = headers
        .get("x-snapshot-allow-stale")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "1");
    let lookup = || {
        let board = state.board.read();
        let cache = state.snapshot_cache.read();
        let c = cache.as_ref()?;
        (c.cache_epoch == state.snapshot_cache_epoch.load(Ordering::Acquire)
            && c.map_generation == state.map_generation.load(Ordering::Acquire)
            && c.version == state.snapshot_version.load(Ordering::Acquire)
            && (c.board_width, c.board_height) == (board.width, board.height))
            .then(|| (c.version, c.board_width, c.board_height, c.gz_bytes.clone(), false, state.current_season_id(), c.map_generation, state.persistent_board_generation.load(Ordering::Acquire)))
    };
    let (snapshot_version, board_width, board_height, compressed, is_stale, season, map, persistent) = if let Some(hit) = lookup() {
        hit
    } else {
        // 撮影前から待っていた要求だけに、開始版以上の同一世代の結果を渡す。
        let start = allow_stale.then(|| {
            let _board = state.board.read();
            (
                state.snapshot_request_id.fetch_add(1, Ordering::Relaxed),
                state.current_season_id(),
                state.map_generation.load(Ordering::Acquire),
                state.snapshot_cache_epoch.load(Ordering::Acquire),
                state.snapshot_version.load(Ordering::Acquire),
            )
        });
        let mut previous = state.snapshot_refresh_lock.lock().await;
        let mut retries = 0;
        loop {
            if let Some(hit) = lookup() { break hit; }
            if let (Some((id, season, map, epoch, min)), Some((cutoff, captured_season, c))) =
                (start, previous.as_ref())
            {
                let board = state.board.read();
                let _cache = state.snapshot_cache.read();
                if id < *cutoff && season == *captured_season && season == state.current_season_id()
                    && map == c.map_generation && map == state.map_generation.load(Ordering::Acquire)
                    && epoch == c.cache_epoch && epoch == state.snapshot_cache_epoch.load(Ordering::Acquire)
                    && (board.width, board.height) == (c.board_width, c.board_height)
                    && min <= c.version && c.version < state.snapshot_version.load(Ordering::Acquire)
                {
                    break (c.version, c.board_width, c.board_height, c.gz_bytes.clone(), true, season, map, state.persistent_board_generation.load(Ordering::Acquire));
                }
            }
            let recheck_cache_epoch = state.snapshot_cache_epoch.load(Ordering::Acquire);
            // 連続塗抹バースト時の再圧縮連発を防ぐため、直近の再構築から最小間隔が未経過なら残時間だけ統合待機する
            let coalesce_wait = {
                let guard = state.snapshot_cache.read();
                guard.as_ref().and_then(|c| {
                    if c.cache_epoch == recheck_cache_epoch {
                        SNAPSHOT_MIN_REBUILD_INTERVAL.checked_sub(c.cached_at.elapsed())
                    } else {
                        None
                    }
                })
            };
            if let Some(wait) = coalesce_wait {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                    if let Some(hit) = lookup() { break hit; }
                }
            }
            // 盤面内容とスナップショットバージョンの不整合を防ぐため同一 board.read() ロック内で一括取得する
            let (cutoff, captured_season, ver, cache_epoch, map_generation, bw, bh, raw_bytes) = {
                let board = state.board.read();
                (
                    state.snapshot_request_id.load(Ordering::Relaxed),
                    state.current_season_id(),
                    state.snapshot_version.load(Ordering::Acquire),
                    state.snapshot_cache_epoch.load(Ordering::Acquire),
                    state.map_generation.load(Ordering::Acquire),
                    board.width,
                    board.height,
                    board.as_bytes_le().into_owned(),
                )
            };
            #[cfg(test)]
            {
                state.snapshot_input_bytes.fetch_add(raw_bytes.len() as u64, Ordering::Relaxed);
                tokio::task::yield_now().await;
            }
            let compressed =
                match tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                    encoder
                        .write_all(&raw_bytes)
                        .map_err(|e| format!("盤面圧縮に失敗しました: {}", e))?;
                    encoder
                        .finish()
                        .map_err(|e| format!("盤面圧縮完了に失敗しました: {}", e))
                })
                .await
                {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(msg)) => return api_internal_err("盤面圧縮失敗", msg),
                    Err(e) => return api_internal_err("盤面圧縮タスク失敗", e),
                };

            let board = state.board.read();
            let mut guard = state.snapshot_cache.write();
            let same_epoch = captured_season == state.current_season_id()
                && state.snapshot_cache_epoch.load(Ordering::Acquire) == cache_epoch
                && state.map_generation.load(Ordering::Acquire) == map_generation
                && (board.width, board.height) == (bw, bh);
            let same_version = state.snapshot_version.load(Ordering::Acquire) == ver;
            if !same_epoch || (!same_version && !allow_stale) {
                retries += 1;
                if retries >= 3 {
                    return api_err(StatusCode::SERVICE_UNAVAILABLE, "盤面更新中です。再取得してください");
                }
                continue;
            }
            let gz_bytes = Bytes::from(compressed);
            let snapshot = crate::state::CachedSnapshot {
                version: ver, cache_epoch, map_generation,
                board_width: bw, board_height: bh,
                gz_bytes: gz_bytes.clone(),
                cached_at: std::time::Instant::now(),
            };
            if !same_version {
                // 現行版専用のキャッシュには入れず、WS 差分で追いつける待機者に限る。
                *previous = Some((cutoff, captured_season, snapshot));
                break (ver, bw, bh, gz_bytes, true, captured_season, map_generation, state.persistent_board_generation.load(Ordering::Acquire));
            }
            *previous = None;
            *guard = Some(snapshot);
            break (ver, bw, bh, gz_bytes, false, state.current_season_id(), map_generation, state.persistent_board_generation.load(Ordering::Acquire));
        }
    };

    let mut resp = (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_ENCODING, "gzip"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        compressed,
    )
        .into_response();
    if is_stale {
        resp.headers_mut().insert(
            HeaderName::from_static("x-snapshot-stale"),
            HeaderValue::from_static("1"),
        );
    }
    if let Ok(val) = HeaderValue::from_str(&board_width.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-width"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&board_height.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-height"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&snapshot_version.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-snapshot-version"), val);
    }
    resp.headers_mut().insert("x-board-persistent-generation", HeaderValue::from(persistent));
    with_board_generation(resp, season, map)
}

#[cfg(test)]
tokio::task_local! { pub(crate) static DEV_CAPTURE_GATE: Arc<tokio::sync::Barrier>; }

/// 開発度盤面配列 (width × height バイト) を gzip 圧縮して高速配信（版別キャッシュ）
pub async fn board_development_snapshot(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    const SNAPSHOT_MIN_REBUILD_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
    // 新クライアントだけが撮影後の連続差分を適用できる。最大128件でヘッダーを制限する。
    let replay = headers.get("x-dev-replay").is_some_and(|v| v == "1");
    let patches = |ver: u64| -> Option<String> {
        let latest = state.dev_snapshot_version.load(Ordering::Acquire);
        if latest == ver { return Some(String::new()); }
        if !replay || latest.checked_sub(ver)? > 128 { return None; }
        let recent = state.dev_recent.lock();
        let mut next = ver;
        let mut out = Vec::new();
        for &(v,x,y,value) in recent.iter().filter(|r| r.0 > ver) {
            next += 1;
            if v != next { return None; }
            out.push((x,y,value));
        }
        if next != latest { return None; }
        serde_json::to_string(&(latest,out)).ok()
    };
    let lookup = || {
        let board = state.board.read();
        let cache = state.dev_snapshot_cache.read();
        let c = cache.as_ref()?;
        let delta = patches(c.version)?;
        (c.cache_epoch == state.dev_snapshot_cache_epoch.load(Ordering::Acquire)
            && c.map_generation == state.map_generation.load(Ordering::Acquire)
            && (delta.is_empty() || c.cached_at.elapsed() < SNAPSHOT_MIN_REBUILD_INTERVAL)
            && (c.board_width, c.board_height) == (board.width, board.height))
            .then(|| (c.version, c.board_width, c.board_height, c.gz_bytes.clone(),
                state.current_season_id(), c.map_generation, state.persistent_board_generation.load(Ordering::Acquire), delta))
    };
    let (dev_version, board_width, board_height, compressed, season, map, persistent, delta) = if let Some(hit) = lookup() {
        hit
    } else {
        let _refresh_guard = state.dev_snapshot_refresh_lock.lock().await;
        let mut retries = 0;
        loop {
            if let Some(hit) = lookup() {
                break hit;
            }
            let recheck_cache_epoch = state.dev_snapshot_cache_epoch.load(Ordering::Acquire);
            let coalesce_wait = {
                let guard = state.dev_snapshot_cache.read();
                guard.as_ref().and_then(|c| {
                    if c.cache_epoch == recheck_cache_epoch {
                        SNAPSHOT_MIN_REBUILD_INTERVAL.checked_sub(c.cached_at.elapsed())
                    } else {
                        None
                    }
                })
            };
            if let Some(wait) = coalesce_wait {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                    if let Some(hit) = lookup() {
                        break hit;
                    }
                }
            }
            let (ver, cache_epoch, map_generation, bw, bh, raw_bytes) = {
                let board = state.board.read();
                (
                    state.dev_snapshot_version.load(Ordering::Acquire),
                    state.dev_snapshot_cache_epoch.load(Ordering::Acquire),
                    state.map_generation.load(Ordering::Acquire),
                    board.width,
                    board.height,
                    board.development_as_bytes().to_vec(),
                )
            };
            #[cfg(test)]
            if let Ok(gate) = DEV_CAPTURE_GATE.try_with(Arc::clone) {
                gate.wait().await;
                gate.wait().await;
            }
            let compressed = match tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
                let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                encoder
                    .write_all(&raw_bytes)
                    .map_err(|e| format!("開発度配列圧縮に失敗しました: {}", e))?;
                encoder
                    .finish()
                    .map_err(|e| format!("開発度配列圧縮完了に失敗しました: {}", e))
            })
            .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(msg)) => return api_internal_err("開発度配列圧縮失敗", msg),
                Err(e) => return api_internal_err("開発度配列圧縮タスク失敗", e),
            };
            let board = state.board.read();
            let mut guard = state.dev_snapshot_cache.write();
            let same_epoch = state.dev_snapshot_cache_epoch.load(Ordering::Acquire) == cache_epoch
                && state.map_generation.load(Ordering::Acquire) == map_generation
                && (board.width, board.height) == (bw, bh);
            let Some(delta) = patches(ver).filter(|_| same_epoch) else {
                retries += 1;
                if retries >= 3 {
                    return api_err(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "開発度盤面更新中です。再取得してください",
                    );
                }
                continue;
            };
            let gz_bytes = Bytes::from(compressed);
            *guard = Some(crate::state::CachedSnapshot {
                version: ver,
                cache_epoch,
                map_generation,
                board_width: bw,
                board_height: bh,
                gz_bytes: gz_bytes.clone(),
                cached_at: std::time::Instant::now(),
            });
            break (ver, bw, bh, gz_bytes, state.current_season_id(), map_generation, state.persistent_board_generation.load(Ordering::Acquire), delta);
        }
    };
    let mut resp = (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CONTENT_ENCODING, "gzip"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        compressed,
    )
        .into_response();
    if !delta.is_empty() {
        resp.headers_mut().insert("x-dev-patches", HeaderValue::from_str(&delta).expect("numeric JSON"));
    }
    if let Ok(val) = HeaderValue::from_str(&board_width.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-width"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&board_height.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-board-height"), val);
    }
    if let Ok(val) = HeaderValue::from_str(&dev_version.to_string()) {
        resp.headers_mut()
            .insert(HeaderName::from_static("x-snapshot-version"), val);
    }
    resp.headers_mut().insert("x-board-persistent-generation", HeaderValue::from(persistent));
    with_board_generation(resp, season, map)
}

#[cfg(test)]
tokio::task_local! { pub(crate) static ECON_SQL: std::cell::Cell<usize>; }

/// 勢力収支計算用の生存勢力間戦争ペア・保護国関係を一括取得する
pub(crate) async fn load_active_economy_diplomacy(
    pool: &sqlx::SqlitePool,
    season_id: i64,
) -> Result<(std::collections::HashSet<(u16, u16)>, Vec<(u16, u16)>), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let result = load_economy_diplomacy_in_tx(&mut tx, season_id).await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn load_economy_diplomacy_in_tx(
    conn: &mut sqlx::SqliteConnection,
    season_id: i64,
) -> Result<(std::collections::HashSet<(u16, u16)>, Vec<(u16, u16)>), sqlx::Error> {
    #[cfg(test)]
    let _ = ECON_SQL.try_with(|n| n.set(n.get() + 1));
    let extinct = crate::db::wars::load_extinct_faction_ids(&mut *conn, season_id).await?;
    #[cfg(test)]
    let _ = ECON_SQL.try_with(|n| n.set(n.get() + 1));
    let war_rows = crate::db::wars::load_pairs(&mut *conn, season_id).await?;
    let mut wars = std::collections::HashSet::with_capacity(war_rows.len());
    for (a, b) in war_rows {
        if let (Ok(ua), Ok(ub)) = (u16::try_from(a), u16::try_from(b)) {
            if ua != 0 && ub != 0 && ua != ub && !extinct.contains(&ua) && !extinct.contains(&ub) {
                wars.insert(crate::board::war_pair_u16(ua, ub));
            }
        }
    }
    #[cfg(test)]
    let _ = ECON_SQL.try_with(|n| n.set(n.get() + 1));
    let prot_rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT suzerain_faction_id, protectorate_faction_id FROM protectorates WHERE season_id = ?",
    )
    .bind(season_id)
    .fetch_all(conn)
    .await?;
    let protectorates = prot_rows
        .into_iter()
        .filter_map(|(s, p)| {
            let su = u16::try_from(s).ok()?;
            let pu = u16::try_from(p).ok()?;
            if su == 0 || pu == 0 || su == pu || extinct.contains(&su) || extinct.contains(&pu) {
                None
            } else {
                Some((su, pu))
            }
        })
        .collect();
    Ok((wars, protectorates))
}

#[derive(Serialize)]
pub struct FactionSummary {
    pub ranking_alliance_id: Option<i64>,
    pub id: i64,
    pub name: String,
    pub color_id: i64,
    pub leader_user_id: i64,
    pub leader_name: String,
    pub initial_core_used: i64,
    pub is_extinct: bool,
    pub territory_count: i64,
    pub core_count: i64,
    pub join_policy: i64,
    pub member_count: i64,
    pub protection_remaining_ticks: i64,
    pub points: i64,
    pub settlement_income: i64,
    pub settlement_upkeep: i64,
    pub settlement_tribute_delta: i64,
    pub settlement_net: i64,
    pub ap_refill_halved: bool,
    pub ap_grant_cooldown_ticks: i64,
    pub season_id: i64,
    pub map_generation: u64,
    pub board_id: String,
    pub clock_ticks: i64,
}

fn board_list_response(bytes: Bytes, season: i64, map: u64) -> Response {
    let response = ([(header::CONTENT_TYPE, "application/json")], bytes).into_response();
    with_board_generation(response, season, map)
}

#[derive(Serialize, sqlx::FromRow)]
struct FactionDisplay {
    id: i64,
    name: String,
    color_id: i64,
}

/// ラベル用の単一 SELECT。盤面切替だけを排他し、通常の塗りや決算を待たない。
pub async fn list_faction_display(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let season = state.current_season_id();
    let map = state.map_generation.load(Ordering::Acquire);
    let rows = sqlx::query_as::<_, FactionDisplay>(
        "SELECT id, name, color_id FROM factions WHERE season_id = ? ORDER BY id",
    )
    .bind(season)
    .fetch_all(&state.pool)
    .await;
    drop(_lifecycle);
    match rows {
        Ok(rows) => with_board_generation(Json(rows).into_response(), season, map),
        Err(e) => api_internal_err("勢力表示一覧取得失敗", e),
    }
}

/// 全勢力の領土（占有率の分母）と現役加盟勢力を単一の SQLite スナップショットで読む。
pub async fn get_alliance_rankings(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let _lifecycle = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let map_generation = state.map_generation.load(Ordering::Acquire);
    let rows = sqlx::query(
        "SELECT f.id, f.name, f.territory_count, m.alliance_id,
                a.name AS alliance_name, a.color_id,
                (SELECT COUNT(*) FROM faction_members WHERE faction_id=f.id) AS member_count
         FROM factions f
         LEFT JOIN live_alliance_members m ON m.season_id=f.season_id AND m.faction_id=f.id
         LEFT JOIN alliances a ON a.id=m.alliance_id AND a.season_id=f.season_id
         WHERE f.season_id=? ORDER BY m.alliance_id, m.designated DESC, m.id, f.id",
    )
    .bind(season_id)
    .fetch_all(&state.pool)
    .await;
    drop(_lifecycle);
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("同盟順位取得失敗", e),
    };
    #[derive(Serialize)]
    struct AllianceRow {
        id: i64,
        name: String,
        color_id: i64,
        members: Vec<i64>,
    }
    let mut alliances = std::collections::BTreeMap::new();
    let mut factions = Vec::with_capacity(rows.len());
    for row in rows {
        let id: i64 = row.get("id");
        let alliance_id: Option<i64> = row.get("alliance_id");
        if let Some(aid) = alliance_id {
            let Some(name) = row.get::<Option<String>, _>("alliance_name") else {
                return api_err(StatusCode::SERVICE_UNAVAILABLE, "同盟情報を再取得してください");
            };
            alliances.entry(aid).or_insert_with(|| AllianceRow {
                id: aid,
                name,
                color_id: row.get("color_id"),
                members: Vec::new(),
            }).members.push(id);
        }
        factions.push(serde_json::json!({
            "id": id, "name": row.get::<String, _>("name"),
            "territory_count": row.get::<i64, _>("territory_count"),
            "member_count": row.get::<i64, _>("member_count"),
            "ranking_alliance_id": alliance_id,
        }));
    }
    let result = serde_json::json!({
        "season_id": season_id, "map_generation": map_generation,
        "factions": factions, "alliances": alliances.into_values().collect::<Vec<_>>(),
    });
    with_board_generation(Json(result).into_response(), season_id, map_generation)
}

pub async fn list_factions(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let season_id = state.current_season_id();
    let ttl = std::time::Duration::from_secs(FACTIONS_CACHE_TTL_SECS);
    if let Ok((json_bytes, map)) = state.read_factions_cache(season_id, ttl) {
        return board_list_response(json_bytes, season_id, map);
    }

    list_factions_with_hook(state, ttl, |_| async {}).await
}

pub(crate) async fn list_factions_with_hook<F, Fut>(
    state: Arc<AppState>,
    ttl: std::time::Duration,
    mut after_sql_read: F,
) -> Response
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    const MAX_CONSISTENT_ATTEMPTS: usize = 3;
    // キャッシュミス時は singleflight ロックで同時 SQL クエリを 1 回に集約する
    let _refresh_guard = state.factions_refresh_lock.lock().await;
    for attempt in 0..MAX_CONSISTENT_ATTEMPTS {
        let version = super::FactionReadVersion::capture(&state);
        let season_id = version.season_id;
        let persistent = state.persistent_board_generation.load(Ordering::Acquire);
        let epoch_before = match state.read_factions_cache(season_id, ttl) {
            Ok((json_bytes, map)) => {
                return board_list_response(json_bytes, season_id, map);
            }
            Err(epoch) => epoch,
        };
        if epoch_before != version.factions_epoch {
            if attempt + 1 < MAX_CONSISTENT_ATTEMPTS {
                tokio::task::yield_now().await;
                continue;
            }
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "勢力一覧が更新中のため再取得してください",
            );
        }

        // 一覧の残Tickと減算基準の時計を同じスナップショットから読む。
        let mut tx = match state.pool.begin().await {
            Ok(tx) => tx,
            Err(e) => return api_internal_err("勢力一覧の読取開始失敗", e),
        };
        let rows = match sqlx::query(
            r#"
            SELECT f.id, f.name, f.color_id, f.leader_user_id, COALESCE(u.username, '(不在)') AS leader_name,
                   f.initial_core_used, f.is_extinct, f.territory_count, f.core_count, f.join_policy,
                   am.alliance_id AS ranking_alliance_id,
                   f.protection_remaining_ticks, f.points, f.ap_grant_cooldown_ticks,
                   COALESCE(mc.member_count, 0) AS member_count
            FROM factions f
            LEFT JOIN live_alliance_members am ON am.season_id=f.season_id AND am.faction_id=f.id
            LEFT JOIN users u ON u.id = f.leader_user_id
            LEFT JOIN (
                SELECT faction_id, COUNT(*) AS member_count
                FROM faction_members
                GROUP BY faction_id
            ) mc ON mc.faction_id = f.id
            WHERE f.season_id = ?
            ORDER BY f.territory_count DESC, f.core_count DESC, f.id ASC
            "#,
        )
        .bind(season_id)
        .fetch_all(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return api_internal_err("勢力一覧取得失敗", e),
        };

        let clock_ticks: i64 = match sqlx::query_scalar("SELECT ticks FROM membership_clock WHERE id = 1")
            .fetch_one(&mut *tx).await
        {
            Ok(ticks) => ticks,
            Err(e) => {
                tracing::warn!("勢力一覧の時計取得失敗: {e}");
                return api_err(StatusCode::SERVICE_UNAVAILABLE, "時計を取得できません。勢力一覧を再取得してください");
            }
        };
        let (wars, protectorates) = match load_economy_diplomacy_in_tx(&mut tx, season_id).await {
            Ok(v) => v,
            Err(e) => return api_internal_err("勢力収支計算用の外交情報取得失敗", e),
        };
        if let Err(e) = tx.commit().await {
            return api_internal_err("勢力一覧の読取終了失敗", e);
        }

        after_sql_read(attempt).await;
        if !version.unchanged(&state) {
            if attempt + 1 < MAX_CONSISTENT_ATTEMPTS { tokio::task::yield_now().await; }
            continue;
        }

        let rules_cfg = state.current_game_rules();
        let cost_cfg = state.current_cost_config();
        let read_state = Arc::clone(&state);
        let read_version = version;
        let economy_by_fid = match tokio::task::spawn_blocking(move || {
            // 盤面ロック内ではスナップショット取得のみ行い、全勢力収支計算はロック外で実行して書き込み待ちを抑える
            let (cells, dev, w, h, topo) = {
                let board = read_state.board.read();
                if !read_version.unchanged(&read_state) { return None; }
                #[cfg(test)]
                read_state.economy_reads.fetch_add(1, Ordering::Relaxed);
                (
                    board.cells.clone(),
                    board.cell_development.clone(),
                    board.width,
                    board.height,
                    board.get_or_build_terrain_topology(),
                )
            };
            Some(crate::board::compute_board_economy(
                &cells,
                &dev,
                w,
                h,
                Some(topo.as_ref()),
                &wars,
                &protectorates,
                &cost_cfg,
                &rules_cfg,
                None,
                None,
                false,
            )
            .by_faction)
        })
        .await
        {
            Ok(None) => {
                if attempt + 1 < MAX_CONSISTENT_ATTEMPTS { tokio::task::yield_now().await; }
                continue;
            }
            Ok(Some(m)) => m,
            Err(e) => return api_internal_err("勢力収支計算タスク失敗", e),
        };

        // SQL 読取・外交・盤面コピーの間で状態が更新されていた場合はキャッシュ保存も 200 返却もせず再集計する
        if !version.unchanged(&state) {
            if attempt + 1 < MAX_CONSISTENT_ATTEMPTS {
                tokio::task::yield_now().await;
                continue;
            }
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "勢力一覧が更新中のため再取得してください",
            );
        }

        let list: Vec<FactionSummary> = rows
            .into_iter()
            .map(|r| {
                let fid: i64 = r.get("id");
                let pts: i64 = r.get("points");
                let econ = u16::try_from(fid)
                    .ok()
                    .and_then(|u| economy_by_fid.get(&u).copied())
                    .unwrap_or_default();
                FactionSummary {
                    ranking_alliance_id: r.get("ranking_alliance_id"),
                    id: fid,
                    name: r.get("name"),
                    color_id: r.get("color_id"),
                    leader_user_id: r.get("leader_user_id"),
                    leader_name: r.get("leader_name"),
                    initial_core_used: r.get("initial_core_used"),
                    is_extinct: r.get("is_extinct"),
                    territory_count: r.get("territory_count"),
                    core_count: r.get("core_count"),
                    join_policy: r.get("join_policy"),
                    member_count: r.get("member_count"),
                    protection_remaining_ticks: r.get("protection_remaining_ticks"),
                    points: pts,
                    settlement_income: econ.income,
                    settlement_upkeep: econ.upkeep,
                    settlement_tribute_delta: econ.tribute_delta,
                    settlement_net: econ.net,
                    ap_refill_halved: pts < 0,
                    ap_grant_cooldown_ticks: r.get("ap_grant_cooldown_ticks"),
                    season_id,
                    map_generation: version.map,
                    board_id: format!("{season_id}:{persistent}"),
                    clock_ticks,
                }
            })
            .collect();

        let json_vec = match serde_json::to_vec(&list) {
            Ok(v) => v,
            Err(e) => return api_internal_err("勢力一覧シリアライズ失敗", e),
        };
        let json_bytes = Bytes::from(json_vec);
        let _ = state.store_factions_cache_if_fresh(season_id, version.map, epoch_before, json_bytes.clone());

        return board_list_response(json_bytes, season_id, version.map);
    }
    api_err(
        StatusCode::SERVICE_UNAVAILABLE,
        "勢力一覧が更新中のため再取得してください",
    )
}

#[derive(Serialize)]
pub struct PlayerRankingEntry {
    pub user_id: i64,
    pub username: String,
    pub painted_count: u32,
    pub faction_id: i64,
    pub faction_name: Option<String>,
    pub faction_color_id: Option<i64>,
}

/// 盤面上に記録されている保有マス数に基づくプレイヤーランキングを返す（公開・レート制限・版別キャッシュ）
pub async fn get_player_rankings(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    // キャッシュと応答ヘッダーの間で同一シーズンの再生成をまたがない。
    let lifecycle = state.season_lifecycle_lock.read().await;
    let season_id = state.current_season_id();
    let ttl = std::time::Duration::from_secs(FACTIONS_CACHE_TTL_SECS);
    if let Ok(json_bytes) = state.read_player_rankings_cache(season_id, ttl) {
        return board_list_response(json_bytes, season_id, state.map_generation.load(Ordering::Acquire));
    }

    drop(lifecycle);
    let _refresh_guard = state.player_rankings_refresh_lock.lock().await;
    let _lifecycle = state.season_lifecycle_lock.read().await;
    const MAX_RANKING_RETRIES: usize = 4;
    for attempt in 0..MAX_RANKING_RETRIES {
        if state.has_inflight_player_rankings_mutation() {
            if attempt + 1 < MAX_RANKING_RETRIES {
                tokio::task::yield_now().await;
            }
            continue;
        }
        let season_id = state.current_season_id();
        let epoch_before = match state.read_player_rankings_cache(season_id, ttl) {
            Ok(json_bytes) => {
                return board_list_response(json_bytes, season_id, state.map_generation.load(Ordering::Acquire));
            }
            Err(epoch) => epoch,
        };

        let state_for_counts = Arc::clone(&state);
        let (revision, counts) = match tokio::task::spawn_blocking(move || {
            state_for_counts.board.painter_counts()
        })
        .await
        {
            Ok(c) => c,
            Err(e) => return api_internal_err("プレイヤーランキング集計タスク失敗", e),
        };
        #[cfg(test)]
        {
            let gate = state.rankings_counted_hook.lock().take();
            if let Some((ready, resume)) = gate {
                ready.notify_one();
                resume.notified().await;
            }
        }
        let rows = if counts.is_empty() {
            Vec::new()
        } else {
            match sqlx::query(
                r#"
                SELECT u.id AS user_id, u.username,
                       COALESCE(f.id, 0) AS faction_id,
                       f.name AS faction_name,
                       f.color_id AS faction_color_id
                FROM users u
                JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
                WHERE u.faction_id != 0
                "#,
            )
            .bind(season_id)
            .fetch_all(&state.pool)
            .await
            {
                Ok(r) => r,
                Err(e) => return api_internal_err("プレイヤーランキング取得失敗", e),
            }
        };
        let json_vec = match tokio::task::spawn_blocking(move || {
            let mut entries: Vec<PlayerRankingEntry> = rows
                .into_iter()
                .filter_map(|r| {
                    let user_id: i64 = r.get("user_id");
                    let uid_u32 = u32::try_from(user_id).ok()?;
                    let painted_count = counts.get(&uid_u32).copied().unwrap_or(0);
                    let faction_id: i64 = r.get("faction_id");
                    if painted_count == 0 || faction_id == 0 {
                        return None;
                    }
                    let faction_name: Option<String> = r.get("faction_name");
                    let faction_color_id: Option<i64> = r.get("faction_color_id");
                    Some(PlayerRankingEntry {
                        user_id,
                        username: r.get("username"),
                        painted_count,
                        faction_id,
                        faction_name,
                        faction_color_id,
                    })
                })
                .collect();
            entries.sort_by(|a, b| {
                b.painted_count
                    .cmp(&a.painted_count)
                    .then_with(|| a.user_id.cmp(&b.user_id))
            });
            serde_json::to_vec(&entries)
        })
        .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return api_internal_err("プレイヤーランキングシリアライズ失敗", e),
            Err(e) => return api_internal_err("プレイヤーランキング変換タスク失敗", e),
        };
        let json_bytes = Bytes::from(json_vec);
        #[cfg(test)]
        if let Some(hook) = state.player_rankings_before_store_hook.lock().as_mut() {
            hook();
        }
        if state.store_player_rankings_cache_if_fresh(revision, season_id, epoch_before, json_bytes.clone()) {
            return board_list_response(json_bytes, season_id, state.map_generation.load(Ordering::Acquire));
        }
        if attempt + 1 < MAX_RANKING_RETRIES {
            tokio::task::yield_now().await;
        }
    }
    api_err(
        StatusCode::SERVICE_UNAVAILABLE,
        "ランキング集計が更新と競合しました。しばらくしてから再試行してください",
    )
}

#[derive(Deserialize)]
pub struct BoardCellQuery {
    pub x: i64,
    pub y: i64,
}

/// 指定座標のセル補足情報（現在勢力の塗りプレイヤー等）を返す（公開・レート制限あり）
pub async fn get_board_cell(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<BoardCellQuery>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }

    let versions = |state: &crate::state::AppState| (
        state.snapshot_version.load(std::sync::atomic::Ordering::Acquire),
        state.dev_snapshot_version.load(std::sync::atomic::Ordering::Acquire),
        state.diplomacy_cache_epoch.load(std::sync::atomic::Ordering::Acquire),
    );
    let (season_id, map_gen, ux, uy, is_land, faction_id, is_core, painter_uid, development, local, detail_version) = {
        let board = state.board.read();
        let season_id = state.current_season_id();
        let map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
        let Ok(ux) = usize::try_from(query.x) else {
            return api_err(StatusCode::BAD_REQUEST, "座標が盤面範囲外です");
        };
        let Ok(uy) = usize::try_from(query.y) else {
            return api_err(StatusCode::BAD_REQUEST, "座標が盤面範囲外です");
        };
        if ux >= board.width || uy >= board.height {
            return api_err(StatusCode::BAD_REQUEST, "座標が盤面範囲外です");
        }
        let cell = board.cells[board.idx(ux, uy)];
        let painter = board.painter_at(ux, uy);
        let dev = board.development_at(ux, uy);
        // 同一読取ロックで対象と8近傍を確認。自国中核までの最短距離は必ず1。
        let adjacent = cell.is_land() && cell.faction_id != 0 && !cell.is_core()
            && (uy.saturating_sub(1)..=(uy+1).min(board.height-1)).any(|y| {
                (ux.saturating_sub(1)..=(ux+1).min(board.width-1)).any(|x| {
                    let c = board.cells[board.idx(x, y)];
                    c.is_land() && c.faction_id == cell.faction_id && c.is_core()
                })
            });
        (season_id, map_gen, ux, uy, cell.is_land(), cell.faction_id, cell.is_core(), painter, dev,
            adjacent.then_some(cell), versions(&state))
    };

    let (painter_user_id, painter_username) = if is_land && faction_id != 0 && painter_uid != 0 {
        let uid_i64 = i64::from(painter_uid);
        match sqlx::query("SELECT username, faction_id FROM users WHERE id = ?")
            .bind(uid_i64)
            .fetch_optional(&state.pool)
            .await
        {
            Ok(Some(row)) if row.get::<i64, _>("faction_id") == i64::from(faction_id) => {
                (Some(uid_i64), Some(row.get::<String, _>("username")))
            }
            Ok(Some(_)) | Ok(None) => (None, None),
            Err(e) => return api_internal_err("塗りプレイヤー名の取得失敗", e),
        }
    } else {
        (None, None)
    };

    let encirclement_required = state.current_game_rules().encirclement_capture_ticks;
    let encirclement_discount_pct = state.current_cost_config().encirclement_attack_discount_pct;
    let mut encirclement_pending = false;
    let mut cached_support: Option<crate::db::support::Support> = None;
    let encirclement_json = if local.is_none() && (encirclement_required > 0 || encirclement_discount_pct > 0)
        && is_land
        && faction_id != 0
        && !is_core
    {
        let enemy_fids = match crate::db::wars::load_active_enemy_fids(&state.pool, season_id, faction_id).await {
            Ok(set) => set,
            Err(e) => return api_internal_err("包囲判定用戦争情報の取得失敗", e),
        };
        let obviously_not_encircled = if enemy_fids.is_empty() {
            true
        } else {
            let board = state.board.read();
            crate::board::is_obviously_not_encircled(&board, ux, uy, faction_id, &enemy_fids)
        };
        if obviously_not_encircled {
            serde_json::Value::Null
        } else if !state.public_cell_diag_limiter.check_and_consume(&ip) {
            encirclement_pending = true;
            serde_json::Value::Null
        } else if let Ok(diag_permit) = state.public_cell_diag_sem.clone().try_acquire_owned() {
            let state_bg = Arc::clone(&state);
            let enemy_fids_prelim = enemy_fids.clone();
            let (prelim, diag_permit) = match tokio::task::spawn_blocking(move || {
                let board = state_bg.board.read();
                let cur_season = state_bg.current_season_id();
                let cur_map_gen = state_bg
                    .map_generation
                    .load(std::sync::atomic::Ordering::Acquire);
                if cur_season != season_id || cur_map_gen != map_gen || ux >= board.width || uy >= board.height {
                    return (
                        crate::board::CellEncirclementPreliminary::Resolved(
                            crate::board::CellEncirclementDiagnosis::not_encircled(
                                encirclement_required,
                            ),
                        ),
                        diag_permit,
                    );
                }
                let cur_cell = board.cells[board.idx(ux, uy)];
                if !cur_cell.is_land() || cur_cell.faction_id != faction_id || cur_cell.is_core() {
                    return (
                        crate::board::CellEncirclementPreliminary::Resolved(
                            crate::board::CellEncirclementDiagnosis::not_encircled(
                                encirclement_required,
                            ),
                        ),
                        diag_permit,
                    );
                }
                let prelim = crate::board::inspect_cell_encirclement_preliminary(
                    &board,
                    ux,
                    uy,
                    faction_id,
                    &enemy_fids_prelim,
                    encirclement_required,
                    |topo| {
                        state_bg.get_or_build_faction_port_seas(
                            &board,
                            cur_season,
                            cur_map_gen,
                            topo,
                            faction_id,
                        )
                    },
                );
                (prelim, diag_permit)
            })
            .await
            {
                Ok(res) => res,
                Err(e) => return api_internal_err("包囲診断タスク失敗", e),
            };

            let diag = match prelim {
                crate::board::CellEncirclementPreliminary::Resolved(diag) => diag,
                crate::board::CellEncirclementPreliminary::NeedsAllySeaSupply {
                    encircled_diag,
                    adjacent_enemy_fids, touched_seas,
                } => {
                    // 沿岸クラスタかつ自勢力発進港なし、または複数隣接敵の同一敵同盟判定時のみ必要範囲の支援情報を照会する
                    let mut support =
                        match crate::db::support::for_faction_and_enemies(
                            &state.pool,
                            season_id,
                            faction_id,
                        )
                        .await
                        {
                            Ok(s) => s,
                            Err(e) => {
                                return api_internal_err("包囲判定用参戦同盟情報の取得失敗", e);
                            }
                        };
                    if !touched_seas.is_empty() {
                        match crate::db::support::for_faction_transit(&state.pool, season_id, faction_id).await {
                            Ok(Some(transit)) => {
                                support.insert((faction_id, 0), transit);
                            }
                            Ok(None) => {}
                            Err(e) => {
                                return api_internal_err("包囲判定用平時同盟情報の取得失敗", e);
                            }
                        }
                    }
                    cached_support = Some(support.clone());
                    let same_enemy_side = crate::board::are_enemies_same_faction_or_alliance(
                        faction_id,
                        &adjacent_enemy_fids,
                        Some(&support),
                    );
                    let has_relevant_ally = crate::board::allied_transit_factions(
                        faction_id,
                        Some(&support),
                    )
                    .is_some()
                        || adjacent_enemy_fids.iter().any(|efid| {
                            support.get(&(faction_id, *efid)).is_some_and(|allies| {
                                allies.iter().any(|&a| a != 0 && a != faction_id)
                            })
                        });
                    if !has_relevant_ally || touched_seas.is_empty() {
                        if same_enemy_side {
                            encircled_diag
                        } else {
                            crate::board::CellEncirclementDiagnosis::not_encircled(
                                encirclement_required,
                            )
                        }
                    } else {
                        let port_factions = crate::board::collect_sea_supply_factions(
                            faction_id,
                            &adjacent_enemy_fids,
                            Some(&support),
                        );
                        let state_bg = Arc::clone(&state);
                        match tokio::task::spawn_blocking(move || {
                            let _diag_permit = diag_permit;
                            let board = state_bg.board.read();
                            let cur_season = state_bg.current_season_id();
                            let cur_map_gen = state_bg
                                .map_generation
                                .load(std::sync::atomic::Ordering::Acquire);
                            if cur_season != season_id || cur_map_gen != map_gen || ux >= board.width || uy >= board.height {
                                return crate::board::CellEncirclementDiagnosis::not_encircled(
                                    encirclement_required,
                                );
                            }
                            let cur_cell = board.cells[board.idx(ux, uy)];
                            if !cur_cell.is_land()
                                || cur_cell.faction_id != faction_id
                                || cur_cell.is_core()
                            {
                                return crate::board::CellEncirclementDiagnosis::not_encircled(
                                    encirclement_required,
                                );
                            }
                            // 同じ確定版なら境界敵・海域は予備診断で確定済み。競合時は従来の再診断に戻す。
                            if state_bg.snapshot_version.load(Ordering::Acquire) == detail_version.0
                                && state_bg.diplomacy_cache_epoch.load(Ordering::Acquire) == detail_version.2 {
                                let topo = board.get_or_build_terrain_topology();
                                let ports = state_bg.get_or_build_factions_port_seas(
                                    &board, cur_season, cur_map_gen, &topo, &port_factions);
                                if crate::board::allied_ports_reach(faction_id,&touched_seas,&ports,&port_factions) {
                                    return crate::board::CellEncirclementDiagnosis {
                                        has_sea_supply: true, cluster_size: encircled_diag.cluster_size,
                                        ..crate::board::CellEncirclementDiagnosis::not_encircled(encirclement_required)
                                    };
                                }
                                return if same_enemy_side { encircled_diag } else {
                                    crate::board::CellEncirclementDiagnosis::not_encircled(encirclement_required)
                                };
                            }
                            crate::board::inspect_cell_encirclement_with_port_seas(
                                &board,
                                ux,
                                uy,
                                faction_id,
                                &enemy_fids,
                                encirclement_required,
                                |topo| {
                                    state_bg.get_or_build_factions_port_seas(
                                        &board,
                                        cur_season,
                                        cur_map_gen,
                                        topo,
                                        &port_factions,
                                    )
                                },
                                Some(&support),
                            )
                        })
                        .await
                        {
                            Ok(d) => d,
                            Err(e) => return api_internal_err("包囲診断タスク失敗", e),
                        }
                    }
                }
            };
            if diag.is_encircled || diag.has_sea_supply {
                serde_json::json!({
                    "is_encircled": diag.is_encircled,
                    "ticks": diag.ticks,
                    "required_ticks": diag.required_ticks,
                    "capturing_faction_id": diag.capturing_faction_id,
                    "cluster_size": diag.cluster_size,
                    "has_sea_supply": diag.has_sea_supply,
                })
            } else {
                serde_json::Value::Null
            }
        } else {
            encirclement_pending = true;
            serde_json::Value::Null
        }
    } else {
        serde_json::Value::Null
    };

    #[cfg(test)]
    let _ = DETAIL_BEFORE_READ.try_with(|hook| hook());
    // 非同期照会・包囲診断の途中で盤面・シーズン・マス所有者が変わった場合は不整合応答を返さない
    {
        let board = state.board.read();
        let cur_season = state.current_season_id();
        let cur_map_gen = state.map_generation.load(std::sync::atomic::Ordering::Acquire);
        let unchanged = versions(&state) == detail_version && cur_season == season_id
            && cur_map_gen == map_gen
            && ux < board.width
            && uy < board.height
            && {
                let c = board.cells[board.idx(ux, uy)];
                c.is_land() == is_land
                    && c.faction_id == faction_id
                    && c.is_core() == is_core
                    && board.painter_at(ux, uy) == painter_uid
                    && board.development_at(ux, uy) == development
            };
        if !unchanged {
            return api_err(
                StatusCode::CONFLICT,
                "マスの状態が更新されました。再取得してください",
            );
        }
    }

    let rules_cfg = state.current_game_rules();
    let cost_cfg = state.current_cost_config();
    let settlement_income = if is_land && faction_id != 0 {
        crate::board::cell_settlement_income(is_core, development, rules_cfg.dev1_core_point_income)
    } else {
        0
    };
    let next_dev_ap_cost = if is_land
        && faction_id != 0
        && is_core
        && rules_cfg.max_development > 1
        && development < rules_cfg.max_development
    {
        Some(cost_cfg.develop_ap_cost(development))
    } else {
        None
    };

    let mut encirclement_json = encirclement_json;
    let (settlement_upkeep, upkeep_no_own_port, upkeep_enemy_old_core, supply_status, supply_elapsed_ticks, supply_limit_ticks) =
        if is_land && faction_id != 0 && !is_core {
            let enemy_fids = match crate::db::wars::load_active_enemy_fids(&state.pool, season_id, faction_id).await {
                Ok(data) => data,
                Err(e) => return api_internal_err("マス詳細用外交情報の取得失敗", e),
            };
            if let Some(cell) = local {
                let board = state.board.read();
                if state.current_season_id() != season_id
                    || state.map_generation.load(std::sync::atomic::Ordering::Acquire) != map_gen
                    || versions(&state) != detail_version || ux >= board.width || uy >= board.height
                    || board.cells[board.idx(ux, uy)] != cell
                    || board.development_at(ux, uy) != development || board.painter_at(ux, uy) != painter_uid
                {
                    return api_err(StatusCode::CONFLICT, "マスの状態が更新されました。再取得してください");
                }
                let old = cell.has_old_core_history() && enemy_fids.contains(&cell.old_core_faction);
                let cost = crate::board::occupied_cell_upkeep(1, rules_cfg.occupied_base_upkeep, &cost_cfg, false, old);
                (cost, false, old, "normal", 0, 0)
            } else {
                let support_opt = if let Some(s) = cached_support.take() {
                    Some(s)
                } else if !enemy_fids.is_empty() {
                    // 戦役に属さない旧形式の戦争だけなら共同参戦支援は成立しない。
                    match sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT 1 FROM diplomacy_wars
                         WHERE season_id = ?1 AND ?2 IN (faction_a, faction_b) AND war_id IS NOT NULL)",
                    )
                    .bind(season_id)
                    .bind(faction_id)
                    .fetch_one(&state.pool)
                    .await
                    {
                        Ok(false) => None,
                        Ok(true) => match crate::db::support::for_faction_and_enemies(
                            &state.pool, season_id, faction_id,
                        ).await {
                            Ok(data) => Some(data),
                            Err(e) => return api_internal_err("マス詳細用支援情報の取得失敗", e),
                        },
                        Err(e) => return api_internal_err("マス詳細用戦役情報の取得失敗", e),
                    }
                } else {
                    None
                };
                let support_for_transit_check = support_opt.clone();
                let enemy_fids_for_transit = enemy_fids.clone();
                let wars = enemy_fids.iter().map(|&enemy| crate::board::war_pair_u16(faction_id, enemy)).collect();
                let state_bg = Arc::clone(&state);
                let enc_req = rules_cfg.encirclement_capture_ticks;
                let sc_req = rules_cfg.supply_cut_abandon_ticks;
                let rules_bg = rules_cfg;
                let cost_bg = cost_cfg;
                #[cfg(test)]
                let gate = DETAIL_GATE.try_with(Arc::clone).ok();
                #[cfg(test)]
                let _ = DETAIL_BEFORE_COPY.try_with(|hook| hook());
                let detail_res = tokio::task::spawn_blocking(move || {
                    // ロック内では状態照合とスナップショット取得のみ行い、重い維持費・補給・港計算はロック外で実行する
                    let (cell_idx, cells_snap, dev_snap, width, height, topo, enc_snap) = {
                        let board = state_bg.board.read();
                        let cur_season = state_bg.current_season_id();
                        let cur_map_gen = state_bg
                            .map_generation
                            .load(std::sync::atomic::Ordering::Acquire);
                        let still_same = cur_season == season_id
                            && cur_map_gen == map_gen
                            && ux < board.width
                            && uy < board.height
                            && {
                                let c = board.cells[board.idx(ux, uy)];
                                c.is_land() == is_land
                                    && c.faction_id == faction_id
                                    && c.is_core() == is_core
                                    && board.painter_at(ux, uy) == painter_uid
                                    && board.development_at(ux, uy) == development
                            };
                        if !still_same || versions(&state_bg) != detail_version {
                            return None;
                        }
                        let cell_idx = board.idx(ux, uy);
                        let topo = board.get_or_build_terrain_topology();
                        if versions(&state_bg) != detail_version { return None; }
                        #[cfg(test)]
                        state_bg.detail_snapshots.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let enc_snap = board.cell_encirclement.clone();
                        (
                            cell_idx,
                            board.cells.clone(),
                            board.cell_development.clone(),
                            board.width,
                            board.height,
                            topo,
                            enc_snap,
                        )
                    };
                    #[cfg(test)]
                    if let Some(gate) = gate { gate(); }
                    // 単一マスの内訳には決算後の上納額を使わない。港の資格は下の補給判定で確認する。
                    let targets = std::collections::HashSet::from([faction_id]);
                    let econ = crate::board::compute_board_economy(
                        &cells_snap,
                        &dev_snap,
                        width,
                        height,
                        Some(topo.as_ref()),
                        &wars,
                        &[],
                        &cost_bg,
                        &rules_bg,
                        None,
                        Some(&targets),
                        if cost_bg.core_distance_rate == 0.0 {
                            crate::board::UpkeepDetails::CellAmount(cell_idx)
                        } else {
                            crate::board::UpkeepDetails::Cell(cell_idx)
                        },
                    );
                    let upkeep_detail = econ.cell_upkeeps.get(&cell_idx).copied().unwrap_or_default();
                    let status = crate::board::inspect_cell_supply_status_on_snapshot(
                        &cells_snap,
                        width,
                        height,
                        &enc_snap,
                        topo.as_ref(),
                        ux,
                        uy,
                        faction_id,
                        &enemy_fids,
                        enc_req,
                        sc_req,
                        cost_bg.encirclement_attack_discount_pct > 0,
                        |topo_ref| {
                            // 非中核・非接続・沿岸マスで実際に海上補給確認が必要なときだけ港海域を取得する
                            let mut port_factions = crate::board::collect_sea_supply_factions(
                                faction_id,
                                &enemy_fids,
                                support_opt.as_ref(),
                            );
                            if let Some(transit) = crate::board::allied_transit_factions(
                                faction_id,
                                support_opt.as_ref(),
                            ) {
                                for &tfid in transit {
                                    if tfid != 0 && !port_factions.contains(&tfid) {
                                        port_factions.push(tfid);
                                    }
                                }
                            }
                            let board = state_bg.board.read();
                            state_bg.get_or_build_factions_port_seas(
                                &board,
                                season_id,
                                map_gen,
                                topo_ref,
                                &port_factions,
                            )
                        },
                        support_opt.as_ref(),
                    );
                    let (st_str, st_elapsed, st_limit, synced_enc_json) = match status {
                        crate::board::CellSupplyStatus::Normal => {
                            ("normal", 0u8, 0u8, Some(serde_json::Value::Null))
                        }
                        crate::board::CellSupplyStatus::SupplyCut {
                            elapsed_ticks,
                            limit_ticks,
                        } => (
                            "supply_cut",
                            elapsed_ticks,
                            limit_ticks,
                            Some(serde_json::Value::Null),
                        ),
                        crate::board::CellSupplyStatus::Encircled {
                            elapsed_ticks,
                            limit_ticks,
                            capturing_faction_id,
                        } => {
                            let enc_json = if enc_req == 0
                                && cost_bg.encirclement_attack_discount_pct == 0
                            {
                                serde_json::Value::Null
                            } else {
                                serde_json::json!({
                                    "is_encircled": true,
                                    "ticks": if limit_ticks == 0 { 0 } else { elapsed_ticks },
                                    "required_ticks": limit_ticks,
                                    "capturing_faction_id": capturing_faction_id,
                                    "has_sea_supply": false,
                                })
                            };
                            ("encircled", elapsed_ticks, limit_ticks, Some(enc_json))
                        }
                    };
                    Some((
                        upkeep_detail.upkeep,
                        upkeep_detail.no_own_port,
                        upkeep_detail.enemy_old_core,
                        st_str,
                        st_elapsed,
                        st_limit,
                        synced_enc_json,
                    ))
                })
                .await;
                match detail_res {
                    Ok(Some((u, no_port, old_core, mut st_str, mut st_el, mut st_lim, mut synced_enc))) => {
                        // 補給切れ候補のときのみ平時含む同盟・保護関係の領土経由補給を遅延照会する
                        if st_str == "supply_cut" && faction_id != 0 {
                            match crate::db::support::for_faction_transit(&state.pool, season_id, faction_id).await {
                                Ok(Some(transit)) => {
                                    let mut sup_with_transit = support_for_transit_check.unwrap_or_default();
                                    sup_with_transit.insert((faction_id, 0), transit.clone());
                                    let mut port_factions = crate::board::collect_sea_supply_factions(
                                        faction_id,
                                        &enemy_fids_for_transit,
                                        Some(&sup_with_transit),
                                    );
                                    for &tfid in transit.iter() {
                                        if tfid != 0 && !port_factions.contains(&tfid) {
                                            port_factions.push(tfid);
                                        }
                                    }
                                    let state_tr = Arc::clone(&state);
                                    let enemy_fids_tr = enemy_fids_for_transit.clone();
                                    let recheck = tokio::task::spawn_blocking(move || {
                                        let board = state_tr.board.read();
                                        let topo = board.get_or_build_terrain_topology();
                                        crate::board::inspect_cell_supply_status_on_snapshot(
                                            &board.cells,
                                            board.width,
                                            board.height,
                                            &board.cell_encirclement,
                                            topo.as_ref(),
                                            ux,
                                            uy,
                                            faction_id,
                                            &enemy_fids_tr,
                                            enc_req,
                                            sc_req,
                                            cost_bg.encirclement_attack_discount_pct > 0,
                                            |topo_ref| {
                                                state_tr.get_or_build_factions_port_seas(
                                                    &board,
                                                    season_id,
                                                    map_gen,
                                                    topo_ref,
                                                    &port_factions,
                                                )
                                            },
                                            Some(&sup_with_transit),
                                        )
                                    }).await;
                                    if let Ok(crate::board::CellSupplyStatus::Normal) = recheck {
                                        st_str = "normal";
                                        st_el = 0;
                                        st_lim = 0;
                                        synced_enc = Some(serde_json::Value::Null);
                                    }
                                }
                                Ok(None) => {}
                                Err(e) => return api_internal_err("マス詳細用同盟領土補給情報の取得失敗", e),
                            }
                        }
                        // 港キャッシュは現盤面を参照する。外交取得前から診断完了まで同じ版だけを返す。
                        if versions(&state) != detail_version || state.current_season_id() != season_id
                            || state.map_generation.load(std::sync::atomic::Ordering::Acquire) != map_gen
                        {
                            return api_err(StatusCode::CONFLICT, "マスの状態が更新されました。再取得してください");
                        }
                        if let Some(next_enc) = synced_enc {
                            // 供給状態と同じスナップショットから包囲表示を同期し、旧「完全包囲」と新「補給切れ」の混在を防ぐ
                            // （診断枠待ち encirclement_pending 時は未確定表示のまま維持する）
                            if !encirclement_pending
                                && !(st_str == "normal"
                                    && encirclement_json
                                        .get("has_sea_supply")
                                        .and_then(|v| v.as_bool())
                                        == Some(true))
                            {
                                let prev_cluster_size = encirclement_json
                                    .get("cluster_size")
                                    .and_then(|v| v.as_u64());
                                encirclement_json = next_enc;
                                if st_str == "encircled" {
                                    if let (Some(obj), Some(cs)) =
                                        (encirclement_json.as_object_mut(), prev_cluster_size)
                                    {
                                        obj.insert("cluster_size".into(), serde_json::json!(cs));
                                    }
                                }
                            }
                        }
                        (u, no_port, old_core, st_str, st_el, st_lim)
                    }
                    Ok(None) => {
                        return api_err(
                            StatusCode::CONFLICT,
                            "マスの状態が更新されました。再取得してください",
                        );
                    }
                    Err(e) => return api_internal_err("マス詳細の集計失敗", e),
                }
            }
        } else {
            (0, false, false, "normal", 0, 0)
        };

    Json(serde_json::json!({
        "season_id": season_id,
        "map_generation": map_gen,
        "x": ux,
        "y": uy,
        "faction_id": faction_id,
        "is_core": is_core,
        "development": development,
        "income_per_tick": settlement_income,
        "settlement_income": settlement_income,
        "settlement_upkeep": settlement_upkeep,
        "upkeep_no_own_port": upkeep_no_own_port,
        "upkeep_enemy_old_core": upkeep_enemy_old_core,
        "supply_status": supply_status,
        "supply_elapsed_ticks": supply_elapsed_ticks,
        "supply_limit_ticks": supply_limit_ticks,
        "next_dev_ap_cost": next_dev_ap_cost,
        "painter_user_id": painter_user_id,
        "painter_username": painter_username,
        "encirclement": encirclement_json,
        "encirclement_pending": encirclement_pending,
    }))
    .into_response()
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static DETAIL_BEFORE_READ: Arc<dyn Fn() + Send + Sync>;
    pub(crate) static DETAIL_BEFORE_COPY: Arc<dyn Fn() + Send + Sync>;
    pub(crate) static DETAIL_GATE: Arc<dyn Fn() + Send + Sync>;
    pub(crate) static ENCIRCLEMENT_READ_GATE: Arc<tokio::sync::Barrier>;
}

/// 盤面上の包囲経過 Tick 疎マップを取得する（クライアントの段階割引計算同期用・版別キャッシュ）
pub async fn get_board_encirclement(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }

    let season_id = state.current_season_id();
    let map_gen = state
        .map_generation
        .load(std::sync::atomic::Ordering::Acquire);
    let ttl = std::time::Duration::from_secs(FACTIONS_CACHE_TTL_SECS);
    if let Ok(json_bytes) = state.read_encirclement_cache(season_id, map_gen, ttl) {
        return ([(header::CONTENT_TYPE, "application/json")], json_bytes).into_response();
    }

    let _refresh_guard = state.encirclement_refresh_lock.lock().await;
    let season_id = state.current_season_id();
    let map_gen = state
        .map_generation
        .load(std::sync::atomic::Ordering::Acquire);
    let epoch_before = match state.read_encirclement_cache(season_id, map_gen, ttl) {
        Ok(json_bytes) => {
            return ([(header::CONTENT_TYPE, "application/json")], json_bytes).into_response();
        }
        Err(epoch) => epoch,
    };

    #[derive(serde::Serialize)]
    struct EncirclementResp {
        board_version: u64,
        cells: Vec<[u32; 3]>,
        supply_cut_cells: Vec<[u32; 3]>,
        supply_cut_abandon_ticks: u8,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        active_cells: Vec<[u32; 2]>,
    }

    // 外交・同盟支援変更は包囲キャッシュ世代で、通常の塗りは盤面版で検出する。
    let version_before = state.snapshot_version.load(Ordering::Acquire);
    let diplomacy_before = state.diplomacy_cache_epoch.load(Ordering::Acquire);
    let rules_cfg = state.current_game_rules();
    let capture_ticks = rules_cfg.encirclement_capture_ticks;
    let supply_cut_abandon_ticks = rules_cfg.supply_cut_abandon_ticks;
    let attack_discount_pct = state.current_cost_config().encirclement_attack_discount_pct;
    // 陥落のみ無効・包囲攻撃ボーナス有効時のみ、経過Tickとは別に現在の成立包囲セルを返す
    let need_active_cells = capture_ticks == 0 && attack_discount_pct > 0;
    let stale = move |s: &AppState| {
        s.snapshot_version.load(Ordering::Acquire) != version_before
            || s.diplomacy_cache_epoch.load(Ordering::Acquire) != diplomacy_before
            || s.encirclement_cache_epoch.load(Ordering::Acquire) != epoch_before
            || s.current_season_id() != season_id
            || s.map_generation.load(Ordering::Acquire) != map_gen
            || s.current_game_rules() != rules_cfg
            || s.current_cost_config().encirclement_attack_discount_pct != attack_discount_pct
    };
    let mut force_classify = false;
    let mut attempt = 0u8;
    let (board_version, json_vec) = loop {
        let has_any_encirclement = !state.board.read().cell_encirclement.is_empty();
        let need_classify = force_classify || has_any_encirclement || need_active_cells;
        let (wars_for_active, support_for_active) = if need_classify {
            let extinct_factions =
                match crate::db::wars::load_extinct_faction_ids(&state.pool, season_id).await {
                    Ok(set) => set,
                    Err(e) => return api_internal_err("包囲状態用解散待ち勢力の取得失敗", e),
                };
            let war_rows = match crate::db::wars::load_pairs(&state.pool, season_id).await {
                Ok(rows) => rows,
                Err(e) => return api_internal_err("包囲状態用戦争情報取得失敗", e),
            };
            let mut wars_set = std::collections::HashSet::with_capacity(war_rows.len());
            for (a, b) in war_rows {
                if let (Ok(ua), Ok(ub)) = (u16::try_from(a), u16::try_from(b)) {
                    if ua != 0
                        && ub != 0
                        && ua != ub
                        && !extinct_factions.contains(&ua)
                        && !extinct_factions.contains(&ub)
                    {
                        wars_set.insert(crate::board::war_pair_u16(ua, ub));
                    }
                }
            }
            let support = match crate::db::support::load(&state.pool, season_id, &extinct_factions).await {
                Ok(s) => Some(s),
                Err(e) => return api_internal_err("包囲状態用同盟支援情報取得失敗", e),
            };
            (wars_set, support)
        } else {
            (std::collections::HashSet::new(), None)
        };

        #[cfg(test)]
        if let Ok(gate) = ENCIRCLEMENT_READ_GATE.try_with(Arc::clone) {
            gate.wait().await;
            gate.wait().await;
        }

        // 同じ開始版での再試行では復旧しない。待機中の要求に更新ロックを譲る。
        if stale(&state) {
            return api_err(StatusCode::SERVICE_UNAVAILABLE, "包囲状態更新中です。再取得してください");
        }
        let state_bg = Arc::clone(&state);
        let built = match tokio::task::spawn_blocking(move || {
            // 盤面読み取りロック内では版番号と必要なスナップショットの取得だけを行い、
            // 全域 BFS 走査と整列はロック解放後に実行して塗り・ティック処理を妨げない。
            let (board_version, raw_enc_entries, classify_snapshot) = {
                let board = state_bg.board.read();
                let board_version = state_bg
                    .snapshot_version
                    .load(std::sync::atomic::Ordering::Acquire);
                if stale(&state_bg) { return Ok(None); }
                let raw_enc_entries: Vec<(usize, u16, u8)> = board
                    .cell_encirclement
                    .iter()
                    .map(|(&idx, enc)| (idx, enc.owner_faction_id, enc.ticks))
                    .collect();
                // 事前判定で経過記録なしと判断した後に初回包囲記録が作成された場合は、
                // 空の交戦集合で誤分類せず外側のループで外交情報を読み直して再計算する
                if !need_classify && !raw_enc_entries.is_empty() {
                    return Ok(None);
                }
                let classify_snapshot = if !raw_enc_entries.is_empty()
                    || (need_active_cells && !wars_for_active.is_empty())
                {
                    #[cfg(test)]
                    state_bg.encirclement_copies.fetch_add(1, Ordering::Relaxed);
                    Some((
                        board.cells.clone(),
                        board.width,
                        board.height,
                        board.get_or_build_terrain_topology(),
                    ))
                } else {
                    None
                };
                (board_version, raw_enc_entries, classify_snapshot)
            };
            let mut encircled_indices: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            let mut supply_cut_indices: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            let mut active_cells = Vec::new();
            if let Some((snapshot_cells, width, height, topo)) = classify_snapshot {
                let clusters = crate::board::find_unsupplied_clusters_with_port_seas(
                    &snapshot_cells,
                    width,
                    height,
                    &topo,
                    &wars_for_active,
                    None,
                    support_for_active.as_ref(),
                    supply_cut_abandon_ticks > 0,
                );
                for cluster in clusters {
                    match cluster.kind {
                        crate::board::UnsuppliedClusterKind::Encircled { .. } => {
                            let owner = u32::from(cluster.owner_faction_id);
                            for idx in cluster.cells {
                                encircled_indices.insert(idx);
                                if need_active_cells {
                                    if let Ok(idx_u32) = u32::try_from(idx) {
                                        active_cells.push([idx_u32, owner]);
                                    }
                                }
                            }
                        }
                        crate::board::UnsuppliedClusterKind::SupplyCut => {
                            for idx in cluster.cells {
                                supply_cut_indices.insert(idx);
                            }
                        }
                    }
                }
                active_cells.sort_unstable_by_key(|pair| pair[0]);
            }

            let mut cells: Vec<[u32; 3]> = Vec::new();
            let mut supply_cut_cells: Vec<[u32; 3]> = Vec::new();
            for (idx, owner, ticks) in raw_enc_entries {
                let Ok(idx_u32) = u32::try_from(idx) else {
                    continue;
                };
                if encircled_indices.contains(&idx) {
                    if capture_ticks > 0 {
                        cells.push([idx_u32, u32::from(owner), u32::from(ticks)]);
                    }
                } else if supply_cut_indices.contains(&idx) && supply_cut_abandon_ticks > 0 {
                    supply_cut_cells.push([idx_u32, u32::from(owner), u32::from(ticks)]);
                }
            }
            serde_json::to_vec(&EncirclementResp {
                board_version,
                cells,
                supply_cut_cells,
                supply_cut_abandon_ticks,
                active_cells,
            })
            .map(|bytes| Some((board_version, bytes)))
        })
        .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return api_internal_err("包囲経過マップシリアライズ失敗", e),
            Err(e) => return api_internal_err("包囲経過マップ生成タスク失敗", e),
        };
        if let Some(v) = built {
            break v;
        }
        attempt += 1;
        if stale(&state) || attempt >= 3 {
            return api_err(
                StatusCode::SERVICE_UNAVAILABLE,
                "包囲状態更新中です。再取得してください",
            );
        }
        force_classify = true;
    };
    let json_bytes = Bytes::from(json_vec);
    // DB コミットから失効までの隙間を避ける。DB 読取・全域走査中は操作を止めない。
    let _action = state.action_mutex.lock().await;
    let _board = state.board.read();
    let after_rules = state.current_game_rules();
    let rules_unchanged = after_rules.encirclement_capture_ticks == capture_ticks
        && after_rules.supply_cut_abandon_ticks == supply_cut_abandon_ticks
        && state.current_cost_config().encirclement_attack_discount_pct == attack_discount_pct;
    if !rules_unchanged
        || version_before != board_version
        || state.snapshot_version.load(Ordering::Acquire) != board_version
        || state.diplomacy_cache_epoch.load(Ordering::Acquire) != diplomacy_before
        || !state.store_encirclement_cache_if_fresh(
            season_id,
            map_gen,
            epoch_before,
            json_bytes.clone(),
        )
    {
        return api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "包囲状態更新中です。再取得してください",
        );
    }

    (
        [(header::CONTENT_TYPE, "application/json")],
        json_bytes,
    )
        .into_response()
}

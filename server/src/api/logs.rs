use super::*;

fn prepare_log_search<'a>(
    state: &'a AppState,
    ip: &str,
    raw: Option<&str>,
) -> Result<(Option<String>, Option<tokio::sync::SemaphorePermit<'a>>), Response> {
    let q = validate_log_search_query(raw)?;
    if q.is_none() {
        return Ok((None, None));
    }
    check_log_search_rate_limit(state, ip)?;
    let permit = state.log_search_sem.try_acquire().map_err(|_| api_err(
        StatusCode::TOO_MANY_REQUESTS,
        "ログ検索が混み合っています。少し待ってから再試行してください",
    ))?;
    Ok((q, Some(permit)))
}

#[derive(Serialize)]
struct LogViewer {
    viewer_user_id: Option<i64>,
    viewer_faction_id: i64,
    viewer_can_manage_members: bool,
}

#[derive(Serialize)]
struct LogPage<T> {
    logs: Vec<T>,
    has_more: bool,
    next_before_id: Option<i64>,
    next_after_id: Option<i64>,
    #[serde(flatten)]
    viewer: Option<LogViewer>,
    #[serde(flatten)]
    seasons: Option<LogSeasons>,
}

#[derive(Serialize)]
struct LogSeasons {
    season_id: i64,
    available_seasons: Vec<i64>,
    season_numbers: std::collections::HashMap<i64, i64>,
}

#[derive(Deserialize)]
pub struct LogsQuery {
    pub category: Option<String>,
    pub limit: Option<i64>,
    pub before_id: Option<i64>,
    pub after_id: Option<i64>,
    pub scope: Option<String>,
    pub faction_id: Option<i64>,
    pub q: Option<String>,
    pub order: Option<String>,
}

#[derive(Serialize)]
pub struct PlayerLogItem {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub faction_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_color_id: Option<u8>,
    pub target_faction_id: i64,
    pub category: String,
    pub summary: String,
    pub visibility: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_cells: Option<Vec<[u16; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_spans: Option<Vec<[u16; 3]>>,
    pub created_at: String,
}

#[derive(Deserialize)]
struct HighlightSpanPayload {
    spans: Vec<[u16; 3]>,
}

fn parse_highlight_area(raw: Option<String>) -> (Option<Vec<[u16; 2]>>, Option<Vec<[u16; 3]>>) {
    let Some(text) = raw else {
        return (None, None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<HighlightSpanPayload>(trimmed) {
            if !parsed.spans.is_empty() {
                return (None, Some(parsed.spans));
            }
        }
        return (None, None);
    }
    if let Ok(parsed) = serde_json::from_str::<Vec<[u16; 2]>>(trimmed) {
        if !parsed.is_empty() {
            return (Some(parsed), None);
        }
    }
    (None, None)
}

/// 行動ログに表示する勢力名・色IDを、対象シーズン内の faction_history と factions からバッチ取得する（生存勢力優先）
pub(super) async fn fetch_log_faction_meta_for_season(
    pool: &mut sqlx::SqliteConnection,
    season_id: i64,
    faction_ids: &[i64],
) -> Result<std::collections::HashMap<i64, (String, u8)>, sqlx::Error> {
    let mut map = std::collections::HashMap::new();
    if faction_ids.is_empty() || season_id <= 0 {
        return Ok(map);
    }

    for chunk in faction_ids.chunks(400) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT faction_id AS id, name, color_id, 0 AS is_live FROM faction_history WHERE season_id = ",
        );
        qb.push_bind(season_id);
        qb.push(" AND faction_id IN (");
        {
            let mut sep = qb.separated(", ");
            for &fid in chunk {
                sep.push_bind(fid);
            }
        }
        qb.push(") UNION ALL SELECT id, name, color_id, 1 AS is_live FROM factions WHERE season_id = ");
        qb.push_bind(season_id);
        qb.push(" AND id IN (");
        {
            let mut sep = qb.separated(", ");
            for &fid in chunk {
                sep.push_bind(fid);
            }
        }
        qb.push(") ORDER BY id ASC, is_live ASC");

        let rows = qb.build().fetch_all(&mut *pool).await?;
        for r in rows {
            let id: i64 = r.get("id");
            let name: String = r.get("name");
            let color_id = r.get::<i64, _>("color_id").clamp(0, crate::palette::MAX_COLOR_ID as i64) as u8;
            map.insert(id, (name, color_id));
        }
    }

    Ok(map)
}

pub(super) const MAX_LOG_SEARCH_CHARS: usize = 64;

pub(super) fn escape_like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    format!("%{}%", out)
}

#[allow(clippy::result_large_err)]
pub(super) fn validate_log_search_query(raw: Option<&str>) -> Result<Option<String>, Response> {
    let Some(q) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if q.chars().count() > MAX_LOG_SEARCH_CHARS {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            format!("検索キーワードは{}文字以内で指定してください", MAX_LOG_SEARCH_CHARS),
        ));
    }
    Ok(Some(q.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_player_logs_common_filters<'a>(
    qb: &mut sqlx::QueryBuilder<'a, sqlx::Sqlite>,
    season_id: i64,
    caller_uid: Option<i64>,
    caller_fid: i64,
    caller_can_manage_members: bool,
    cat: &'a str,
    after_id: Option<i64>,
    before_id: Option<i64>,
    like_pattern: Option<&str>,
) {
    qb.push(" WHERE season_id = ");
    qb.push_bind(season_id);

    if let Some(uid) = caller_uid {
        qb.push(" AND (visibility = ");
        qb.push_bind(LOG_VISIBILITY_PUBLIC);
        if caller_fid > 0 {
            qb.push(" OR (visibility = ");
            qb.push_bind(LOG_VISIBILITY_FACTION);
            qb.push(" AND faction_id = ");
            qb.push_bind(caller_fid);
            qb.push(")");
            qb.push(" OR (visibility = ");
            qb.push_bind(LOG_VISIBILITY_DIPLOMACY_PARTIES);
            qb.push(" AND (faction_id = ");
            qb.push_bind(caller_fid);
            qb.push(" OR target_faction_id = ");
            qb.push_bind(caller_fid);
            qb.push("))");
        }
        qb.push(" OR (visibility = ");
        qb.push_bind(LOG_VISIBILITY_FACTION_MANAGER);
        qb.push(" AND (user_id = ");
        qb.push_bind(uid);
        if caller_fid > 0 && caller_can_manage_members {
            qb.push(" OR faction_id = ");
            qb.push_bind(caller_fid);
        }
        qb.push("))");
        if caller_fid > 0 && caller_can_manage_members {
            qb.push(" OR (visibility = ");
            qb.push_bind(LOG_VISIBILITY_FACTION_MANAGER_ONLY);
            qb.push(" AND faction_id = ");
            qb.push_bind(caller_fid);
            qb.push(")");
        }
        qb.push(")");
    } else {
        qb.push(" AND visibility = ");
        qb.push_bind(LOG_VISIBILITY_PUBLIC);
    }

    if !cat.is_empty() && cat != "all" {
        qb.push(" AND category = ");
        qb.push_bind(cat);
    } else {
        // ap カテゴリログは管理画面の監査ログ専用とし、プレイヤー側ログ画面には表示しない
        qb.push(" AND category != 'ap'");
    }

    if let Some(aid) = after_id {
        qb.push(" AND id > ");
        qb.push_bind(aid);
    }

    if let Some(bid) = before_id {
        qb.push(" AND id < ");
        qb.push_bind(bid);
    }

    if let Some(pat) = like_pattern {
        let pat_owned = pat.to_string();
        qb.push(" AND (username LIKE ");
        qb.push_bind(pat_owned.clone());
        qb.push(" ESCAPE '\\' OR summary LIKE ");
        qb.push_bind(pat_owned);
        qb.push(" ESCAPE '\\')");
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_player_logs_union_branch<'a>(
    qb: &mut sqlx::QueryBuilder<'a, sqlx::Sqlite>,
    season_id: i64,
    caller_uid: Option<i64>,
    caller_fid: i64,
    caller_can_manage_members: bool,
    cat: &'a str,
    after_id: Option<i64>,
    before_id: Option<i64>,
    like_pattern: Option<&str>,
    extra_col: &'static str,
    bind_val: i64,
    order_kw: &'static str,
    limit: i64,
) {
    qb.push("SELECT * FROM (SELECT id, user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at FROM player_logs");
    push_player_logs_common_filters(
        qb,
        season_id,
        caller_uid,
        caller_fid,
        caller_can_manage_members,
        cat,
        after_id,
        before_id,
        like_pattern,
    );
    qb.push(" AND ");
    qb.push(extra_col);
    qb.push(" != 0 AND ");
    qb.push(extra_col);
    qb.push(" = ");
    qb.push_bind(bind_val);
    qb.push(" ORDER BY id ");
    qb.push(order_kw);
    qb.push(" LIMIT ");
    qb.push_bind(limit + 1);
    qb.push(")");
}

pub async fn get_player_logs(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<LogsQuery>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let season_id = state.current_season_id();
    let limit = query.limit.unwrap_or(100).clamp(1, 300);
    let cat = query.category.as_deref().unwrap_or("all").trim();
    if !matches!(
        cat,
        "" | "all" | "territory" | "war" | "faction" | "diplomacy" | "system"
    ) {
        return api_err(StatusCode::BAD_REQUEST, "無効なカテゴリ指定です");
    }
    let scope = query.scope.as_deref().unwrap_or("all").trim();
    if !matches!(scope, "" | "all" | "mine" | "faction") {
        return api_err(StatusCode::BAD_REQUEST, "無効なスコープ指定です");
    }
    let order_raw = query.order.as_deref().unwrap_or("desc").trim();
    if !matches!(order_raw, "" | "desc" | "asc") {
        return api_err(StatusCode::BAD_REQUEST, "無効な並び順指定です");
    }
    let is_asc = order_raw == "asc";

    let (q_trimmed, _log_search_permit) = match prepare_log_search(&state, &ip, query.q.as_deref()) {
        Ok(search) => search,
        Err(response) => return response,
    };
    let like_pattern = q_trimmed.as_deref().map(escape_like_pattern);

    let after_id = query.after_id.filter(|&id| id > 0);
    let before_id = query.before_id.filter(|&id| id > 0);
    let (resolved_uid, mut tx) = match super::auth_api::optional_read_session(&state, &headers).await {
        Ok(session) => session,
        Err(r) => return r,
    };
    let (caller_uid, caller_fid, caller_can_manage_members): (Option<i64>, i64, bool) =
        if let Some(uid) = resolved_uid {
            match sqlx::query(
                r#"
                SELECT
                    COALESCE(f.id, 0) AS active_faction_id,
                    CASE
                        WHEN f.id IS NOT NULL AND (
                            f.leader_user_id = u.id
                            OR COALESCE(fm.is_vice_leader, 0) != 0
                        ) THEN 1 ELSE 0
                    END AS can_manage_members
                FROM users u
                LEFT JOIN factions f ON f.id = u.faction_id AND f.season_id = ?
                LEFT JOIN faction_members fm ON fm.faction_id = f.id AND fm.user_id = u.id
                WHERE u.id = ?
                "#,
            )
            .bind(season_id)
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await
            {
                Ok(Some(r)) => (
                    Some(uid),
                    r.get::<i64, _>("active_faction_id"),
                    r.get::<i64, _>("can_manage_members") != 0,
                ),
                Ok(None) => (None, 0, false),
                Err(e) => return api_internal_err("ユーザー勢力確認失敗", e),
            }
        } else {
            (None, 0, false)
        };
    let viewer = LogViewer {
        viewer_user_id: caller_uid,
        viewer_faction_id: caller_fid,
        viewer_can_manage_members: caller_can_manage_members,
    };

    if let (Some(aid), Some(bid)) = (after_id, before_id) {
        if bid <= aid.saturating_add(1) {
            return Json(LogPage {
                logs: Vec::<PlayerLogItem>::new(),
                has_more: false,
                next_before_id: None,
                next_after_id: None,
                viewer: Some(viewer),
                seasons: None,
            })
            .into_response();
        }
    }

    if (scope == "mine" && caller_uid.is_none()) || (scope == "faction" && caller_fid <= 0) {
        return Json(LogPage {
            logs: Vec::<PlayerLogItem>::new(),
            has_more: false,
            next_before_id: None,
            next_after_id: None,
            viewer: Some(viewer),
            seasons: None,
        })
        .into_response();
    }

    let filter_fid: Option<i64> = if scope == "faction" {
        Some(caller_fid)
    } else if scope != "mine" {
        query.faction_id.filter(|&id| id > 0)
    } else {
        None
    };

    let order_kw = if is_asc { "ASC" } else { "DESC" };
    // faction_id/target_faction_id および user_id/actor_user_id の OR 条件はインデックスが効かないため、UNION 統合で各部分インデックスを活用する
    let mut qb = if let Some(fid) = filter_fid {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("");
        push_player_logs_union_branch(
            &mut qb,
            season_id,
            caller_uid,
            caller_fid,
            caller_can_manage_members,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
            "faction_id",
            fid,
            order_kw,
            limit,
        );
        qb.push(" UNION ");
        push_player_logs_union_branch(
            &mut qb,
            season_id,
            caller_uid,
            caller_fid,
            caller_can_manage_members,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
            "target_faction_id",
            fid,
            order_kw,
            limit,
        );
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    } else if scope == "mine" {
        let uid = caller_uid.expect("scope=mine は事前チェック済み");
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("");
        push_player_logs_union_branch(
            &mut qb,
            season_id,
            caller_uid,
            caller_fid,
            caller_can_manage_members,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
            "user_id",
            uid,
            order_kw,
            limit,
        );
        qb.push(" UNION ");
        push_player_logs_union_branch(
            &mut qb,
            season_id,
            caller_uid,
            caller_fid,
            caller_can_manage_members,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
            "actor_user_id",
            uid,
            order_kw,
            limit,
        );
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    } else {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at FROM player_logs",
        );
        push_player_logs_common_filters(
            &mut qb,
            season_id,
            caller_uid,
            caller_fid,
            caller_can_manage_members,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
        );
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    };

    let mut rows = match qb.build().fetch_all(&mut *tx).await {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("行動ログ取得失敗", e),
    };

    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }

    let unique_fids: Vec<i64> = rows
        .iter()
        .filter_map(|r| {
            let fid: i64 = r.get("faction_id");
            (fid > 0).then_some(fid)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let faction_meta = match fetch_log_faction_meta_for_season(&mut tx, season_id, &unique_fids).await {
        Ok(m) => m,
        Err(e) => return api_internal_err("行動ログ勢力名取得失敗", e),
    };
    if let Err(e) = tx.commit().await {
        return api_internal_err("行動ログ読み取り終了失敗", e);
    }

    // 保管済みの旧形式・不正な座標も従来どおり検証し、汎用JSONツリーを経由せずに出力する。
    match tokio::task::spawn_blocking(move || {
        let logs: Vec<PlayerLogItem> = rows
            .into_iter()
            .map(|r| {
                let visibility: i64 = r.get("visibility");
                let faction_id: i64 = r.get("faction_id");
                let (faction_name, faction_color_id) = if faction_id > 0 {
                    match faction_meta.get(&faction_id) {
                        Some((name, cid)) => (Some(name.clone()), Some(*cid)),
                        None => (None, None),
                    }
                } else {
                    (None, None)
                };
                let (highlight_cells, highlight_spans) =
                    parse_highlight_area(r.get("highlight_cells"));
                PlayerLogItem {
                    id: r.get("id"),
                    user_id: r.get("user_id"),
                    username: r.get("username"),
                    faction_id,
                    faction_name,
                    faction_color_id,
                    target_faction_id: r.get("target_faction_id"),
                    category: r.get("category"),
                    summary: r.get("summary"),
                    visibility,
                    highlight_cells,
                    highlight_spans,
                    created_at: r.get("created_at"),
                }
            })
            .collect();

        let next_before_id = if !is_asc && has_more {
            logs.last().map(|l| l.id)
        } else {
            None
        };
        let next_after_id = if is_asc && has_more {
            logs.last().map(|l| l.id)
        } else {
            None
        };

        Json(LogPage {
            logs,
            has_more,
            next_before_id,
            next_after_id,
            viewer: Some(viewer),
            seasons: None,
        }).into_response()
    }).await {
        Ok(response) => response,
        Err(e) => api_internal_err("行動ログの変換失敗", e),
    }
}

#[derive(Deserialize)]
pub struct AdminLogsQuery {
    pub category: Option<String>,
    pub limit: Option<i64>,
    pub before_id: Option<i64>,
    pub after_id: Option<i64>,
    pub faction_id: Option<i64>,
    pub visibility: Option<String>,
    pub season_id: Option<i64>,
    pub q: Option<String>,
    pub order: Option<String>,
}

#[derive(Serialize)]
pub struct AdminLogItem {
    pub id: i64,
    pub season_id: i64,
    pub user_id: i64,
    pub username: String,
    pub faction_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faction_color_id: Option<u8>,
    pub target_faction_id: i64,
    pub category: String,
    pub summary: String,
    pub visibility: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_cells: Option<Vec<[u16; 2]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight_spans: Option<Vec<[u16; 3]>>,
    pub created_at: String,
}

pub(super) fn push_admin_logs_common_filters<'a>(
    qb: &mut sqlx::QueryBuilder<'a, sqlx::Sqlite>,
    target_season_id: i64,
    vis: &str,
    cat: &'a str,
    after_id: Option<i64>,
    before_id: Option<i64>,
    like_pattern: Option<&str>,
) {
    qb.push(" WHERE 1=1");
    if target_season_id > 0 {
        qb.push(" AND season_id = ");
        qb.push_bind(target_season_id);
    }

    if vis == "public" {
        qb.push(" AND visibility = ");
        qb.push_bind(LOG_VISIBILITY_PUBLIC);
        // ap カテゴリログは管理画面の監査ログ専用であり全体公開ではないため除外する
        qb.push(" AND category != 'ap'");
    } else if vis == "faction" {
        // 部分インデックス idx_player_logs_season_private / idx_player_logs_private_id (WHERE visibility != 0) を選択させる
        qb.push(" AND visibility != 0 AND visibility != ");
        qb.push_bind(LOG_VISIBILITY_ADMIN_ONLY);
        qb.push(" AND category != 'ap'");
    } else if vis == "admin" && cat != "ap" {
        // 部分インデックス idx_player_logs_season_private / idx_player_logs_private_id (WHERE visibility != 0) を選択させる
        qb.push(" AND visibility != 0 AND visibility = ");
        qb.push_bind(LOG_VISIBILITY_ADMIN_ONLY);
    } else if vis == "manager" {
        // 部分インデックス idx_player_logs_season_private / idx_player_logs_private_id (WHERE visibility != 0) を選択させる
        qb.push(" AND visibility != 0 AND visibility IN (");
        qb.push_bind(LOG_VISIBILITY_FACTION_MANAGER);
        qb.push(", ");
        qb.push_bind(LOG_VISIBILITY_FACTION_MANAGER_ONLY);
        qb.push(") AND category != 'ap'");
    }

    if !cat.is_empty() && cat != "all" {
        qb.push(" AND category = ");
        qb.push_bind(cat);
    }

    if let Some(aid) = after_id {
        qb.push(" AND id > ");
        qb.push_bind(aid);
    }

    if let Some(bid) = before_id {
        qb.push(" AND id < ");
        qb.push_bind(bid);
    }

    if let Some(pat) = like_pattern {
        let pat_owned = pat.to_string();
        qb.push(" AND (username LIKE ");
        qb.push_bind(pat_owned.clone());
        qb.push(" ESCAPE '\\' OR summary LIKE ");
        qb.push_bind(pat_owned);
        qb.push(" ESCAPE '\\')");
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_admin_logs_branch<'a>(
    qb: &mut sqlx::QueryBuilder<'a, sqlx::Sqlite>,
    target_season_id: i64,
    vis: &str,
    cat: &'a str,
    after_id: Option<i64>,
    before_id: Option<i64>,
    like_pattern: Option<&str>,
    extra_col_and_val: Option<(&'static str, i64)>,
    order_kw: &'static str,
    limit: i64,
) {
    qb.push("SELECT * FROM (SELECT id, season_id, user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at FROM player_logs");
    push_admin_logs_common_filters(
        qb,
        target_season_id,
        vis,
        cat,
        after_id,
        before_id,
        like_pattern,
    );
    if let Some((col, val)) = extra_col_and_val {
        qb.push(" AND ");
        qb.push(col);
        qb.push(" != 0 AND ");
        qb.push(col);
        qb.push(" = ");
        qb.push_bind(val);
    }
    qb.push(" ORDER BY id ");
    qb.push(order_kw);
    qb.push(" LIMIT ");
    qb.push_bind(limit + 1);
    qb.push(")");
}

pub async fn admin_get_logs(
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<AdminLogsQuery>,
) -> Response {
    let ip = extract_client_ip_with_config(addr, &headers, &state.config);
    if let Err(r) = check_read_rate_limit(&state, &ip) {
        return r;
    }
    let (q_trimmed, _log_search_permit) = match prepare_log_search(&state, &ip, query.q.as_deref()) {
        Ok(search) => search,
        Err(response) => return response,
    };
    let _admin_id = match resolve_admin(&state, &headers).await {
        Ok(id) => id,
        Err(response) => return response,
    };

    let current_season_id = state.current_season_id();
    let target_season_id = query.season_id.map(|id| id.max(0)).unwrap_or(current_season_id);
    let limit = query.limit.unwrap_or(100).clamp(1, 300);
    let cat = query.category.as_deref().unwrap_or("all").trim();
    if !matches!(
        cat,
        "" | "all" | "territory" | "war" | "faction" | "diplomacy" | "ap" | "system"
    ) {
        return api_err(StatusCode::BAD_REQUEST, "無効なカテゴリ指定です");
    }
    let vis = query.visibility.as_deref().unwrap_or("all").trim();
    if !matches!(vis, "" | "all" | "public" | "faction" | "manager" | "admin") {
        return api_err(StatusCode::BAD_REQUEST, "無効な公開範囲指定です");
    }
    let order_raw = query.order.as_deref().unwrap_or("desc").trim();
    if !matches!(order_raw, "" | "desc" | "asc") {
        return api_err(StatusCode::BAD_REQUEST, "無効な並び順指定です");
    }
    let is_asc = order_raw == "asc";

    let like_pattern = q_trimmed.as_deref().map(escape_like_pattern);

    let mut available_seasons: Vec<i64> = match fetch_distinct_log_seasons(&state.pool).await {
        Ok(seasons) => seasons,
        Err(e) => return api_internal_err("利用可能シーズン一覧取得失敗", e),
    };
    if !available_seasons.contains(&current_season_id) {
        available_seasons.push(current_season_id);
        available_seasons.sort_unstable_by(|a, b| b.cmp(a));
    }
    let mut season_numbers = match sqlx::query_as::<_, (i64, i64)>(
        "SELECT season_id, season_number FROM timelapse_archives WHERE season_id >= ?"
    ).bind(available_seasons.last().copied().unwrap_or(current_season_id)).fetch_all(&state.pool).await {
        Ok(rows) => rows.into_iter().collect::<std::collections::HashMap<_, _>>(),
        Err(e) => return api_internal_err("シーズン番号取得失敗", e),
    };
    season_numbers.insert(current_season_id, state.current_cycle_id());

    let after_id = query.after_id.filter(|&id| id > 0);
    let before_id = query.before_id.filter(|&id| id > 0);
    if let (Some(aid), Some(bid)) = (after_id, before_id) {
        if bid <= aid.saturating_add(1) {
            return Json(serde_json::json!({
                "logs": Vec::<AdminLogItem>::new(),
                "has_more": false,
                "next_before_id": serde_json::Value::Null,
                "next_after_id": serde_json::Value::Null,
                "season_id": target_season_id,
                "available_seasons": available_seasons,
                "season_numbers": season_numbers,
            }))
            .into_response();
        }
    }

    let filter_fid = query.faction_id.filter(|&id| id > 0);
    let order_kw = if is_asc { "ASC" } else { "DESC" };
    const MAX_CROSS_SEASON_UNION_BRANCHES: usize = 16;
    let has_cat_filter = !cat.is_empty() && cat != "all";

    let mut qb = if vis == "admin" && !has_cat_filter {
        // 旧APログは visibility=0。非公開用とカテゴリ用のインデックスを分けて使い、
        // 新形式のAPや両方の勢力列に一致した行は UNION で重複を除く。
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("");
        let ap_seasons = if target_season_id == 0
            && available_seasons.len() <= MAX_CROSS_SEASON_UNION_BRANCHES
        {
            available_seasons.as_slice()
        } else {
            std::slice::from_ref(&target_season_id)
        };
        for (idx, column) in ["faction_id", "target_faction_id"].into_iter().enumerate() {
            if idx > 0 {
                if filter_fid.is_none() {
                    break;
                }
                qb.push(" UNION ");
            }
            let extra = filter_fid.map(|fid| (column, fid));
            push_admin_logs_branch(
                &mut qb, target_season_id, vis, cat, after_id, before_id,
                like_pattern.as_deref(), extra, order_kw, limit,
            );
            for &sid in ap_seasons {
                qb.push(" UNION ");
                push_admin_logs_branch(
                    &mut qb, sid, "all", "ap", after_id, before_id,
                    like_pattern.as_deref(), extra, order_kw, limit,
                );
            }
        }
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    } else if target_season_id > 0 {
        if let Some(fid) = filter_fid {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("");
            push_admin_logs_branch(
                &mut qb,
                target_season_id,
                vis,
                cat,
                after_id,
                before_id,
                like_pattern.as_deref(),
                Some(("faction_id", fid)),
                order_kw,
                limit,
            );
            qb.push(" UNION ");
            push_admin_logs_branch(
                &mut qb,
                target_season_id,
                vis,
                cat,
                after_id,
                before_id,
                like_pattern.as_deref(),
                Some(("target_faction_id", fid)),
                order_kw,
                limit,
            );
            qb.push(" ORDER BY id ");
            qb.push(order_kw);
            qb.push(" LIMIT ");
            qb.push_bind(limit + 1);
            qb
        } else {
            let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "SELECT id, season_id, user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at FROM player_logs",
            );
            push_admin_logs_common_filters(
                &mut qb,
                target_season_id,
                vis,
                cat,
                after_id,
                before_id,
                like_pattern.as_deref(),
            );
            qb.push(" ORDER BY id ");
            qb.push(order_kw);
            qb.push(" LIMIT ");
            qb.push_bind(limit + 1);
            qb
        }
    } else if !available_seasons.is_empty()
        && available_seasons.len() <= MAX_CROSS_SEASON_UNION_BRANCHES
        && vis != "faction"
        && vis != "manager"
        && (filter_fid.is_some() || has_cat_filter)
    {
        // 全シーズン横断でも各シーズン単位のインデックスを活用するため、UNION / UNION ALL で結合する
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new("");
        if let Some(fid) = filter_fid {
            for (idx, &sid) in available_seasons.iter().enumerate() {
                if idx > 0 {
                    qb.push(" UNION ");
                }
                push_admin_logs_branch(
                    &mut qb,
                    sid,
                    vis,
                    cat,
                    after_id,
                    before_id,
                    like_pattern.as_deref(),
                    Some(("faction_id", fid)),
                    order_kw,
                    limit,
                );
                qb.push(" UNION ");
                push_admin_logs_branch(
                    &mut qb,
                    sid,
                    vis,
                    cat,
                    after_id,
                    before_id,
                    like_pattern.as_deref(),
                    Some(("target_faction_id", fid)),
                    order_kw,
                    limit,
                );
            }
        } else {
            for (idx, &sid) in available_seasons.iter().enumerate() {
                if idx > 0 {
                    qb.push(" UNION ALL ");
                }
                push_admin_logs_branch(
                    &mut qb,
                    sid,
                    vis,
                    cat,
                    after_id,
                    before_id,
                    like_pattern.as_deref(),
                    None,
                    order_kw,
                    limit,
                );
            }
        }
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    } else {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
            "SELECT id, season_id, user_id, username, faction_id, target_faction_id, category, summary, visibility, highlight_cells, created_at FROM player_logs",
        );
        push_admin_logs_common_filters(
            &mut qb,
            target_season_id,
            vis,
            cat,
            after_id,
            before_id,
            like_pattern.as_deref(),
        );
        if let Some(fid) = filter_fid {
            qb.push(" AND (faction_id = ");
            qb.push_bind(fid);
            qb.push(" OR target_faction_id = ");
            qb.push_bind(fid);
            qb.push(")");
        }
        qb.push(" ORDER BY id ");
        qb.push(order_kw);
        qb.push(" LIMIT ");
        qb.push_bind(limit + 1);
        qb
    };

    let mut rows = match qb.build().fetch_all(&state.pool).await {
        Ok(rows) => rows,
        Err(e) => return api_internal_err("管理者監査ログ取得失敗", e),
    };

    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }

    let mut fids_by_season: std::collections::BTreeMap<i64, std::collections::BTreeSet<i64>> =
        std::collections::BTreeMap::new();
    for r in &rows {
        let sid: i64 = r.get("season_id");
        let fid: i64 = r.get("faction_id");
        if sid > 0 && fid > 0 {
            fids_by_season.entry(sid).or_default().insert(fid);
        }
    }
    let mut faction_meta_by_season: std::collections::HashMap<(i64, i64), (String, u8)> =
        std::collections::HashMap::new();
    for (sid, fid_set) in fids_by_season {
        let fids: Vec<i64> = fid_set.into_iter().collect();
        let mut conn = match state.pool.acquire().await {
            Ok(conn) => conn,
            Err(e) => return api_internal_err("勢力情報接続失敗", e),
        };
        match fetch_log_faction_meta_for_season(&mut conn, sid, &fids).await {
            Ok(season_map) => {
                for (fid, meta) in season_map {
                    faction_meta_by_season.insert((sid, fid), meta);
                }
            }
            Err(e) => return api_internal_err("管理者監査ログ勢力名取得失敗", e),
        }
    }

    // 保管済みの旧形式・不正な座標も従来どおり検証し、汎用JSONツリーを経由せずに出力する。
    match tokio::task::spawn_blocking(move || {
        let logs: Vec<AdminLogItem> = rows
            .into_iter()
            .map(|r| {
                let category: String = r.get("category");
                let visibility = if category == "ap" {
                    LOG_VISIBILITY_ADMIN_ONLY
                } else {
                    r.get("visibility")
                };
                let sid: i64 = r.get("season_id");
                let faction_id: i64 = r.get("faction_id");
                let (faction_name, faction_color_id) = if faction_id > 0 {
                    match faction_meta_by_season.get(&(sid, faction_id)) {
                        Some((name, cid)) => (Some(name.clone()), Some(*cid)),
                        None => (None, None),
                    }
                } else {
                    (None, None)
                };
                let (highlight_cells, highlight_spans) =
                    parse_highlight_area(r.get("highlight_cells"));
                AdminLogItem {
                    id: r.get("id"),
                    season_id: sid,
                    user_id: r.get("user_id"),
                    username: r.get("username"),
                    faction_id,
                    faction_name,
                    faction_color_id,
                    target_faction_id: r.get("target_faction_id"),
                    category,
                    summary: r.get("summary"),
                    visibility,
                    highlight_cells,
                    highlight_spans,
                    created_at: r.get("created_at"),
                }
            })
            .collect();

        let next_before_id = if !is_asc && has_more {
            logs.last().map(|l| l.id)
        } else {
            None
        };
        let next_after_id = if is_asc && has_more {
            logs.last().map(|l| l.id)
        } else {
            None
        };

        Json(LogPage {
            logs,
            has_more,
            next_before_id,
            next_after_id,
            viewer: None,
            seasons: Some(LogSeasons { season_id: target_season_id, available_seasons, season_numbers }),
        }).into_response()
    }).await {
        Ok(response) => response,
        Err(e) => api_internal_err("行動ログの変換失敗", e),
    }
}
